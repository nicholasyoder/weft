// ---------------------------------------------------------------------------
// liquid_sim.wgsl — liquid in three dimensions (ADR-0117), stepped by
// gpu/liquid.rs: a box of position-based MPM (Lewin 2024) for whatever
// fluid its numbers say, and, for live water's fall, the parcels that leave
// its lip, fall through the air and land in the box or on the lake.
// Scattering adds whole numbers, so the order particles are in never shows.
// ---------------------------------------------------------------------------

struct Liquid {
    // Nodes along x, y, z, and how many particles there's room for.
    n: vec4<i32>,
    // xyz: where node 0 is. w: metres a cell.
    low: vec4<f32>,
    // x: gravity, cells a substep a substep. y: seconds a substep. z:
    // seconds a tick. w: seconds into the sim.
    step: vec4<f32>,
    // x: how much of its shear goes each iteration. y: how far it's
    // strained before it yields, 0 for what flows. z: how hard its volume
    // is kept. w: particles a full cell.
    fluid: vec4<f32>,
    // x: the tick. y: how many lips. z: 0 a box by itself, 1 parcels only,
    // 2 both. w: how many parcels there's room for.
    more: vec4<i32>,
    // x: m³ a parcel, or how readily a box by itself froths. y: parcels a particle. z: nodes up the solids go.
    // w: the height of the floor.
    fall: vec4<f32>,
    // Where a box's fluid is poured: xyz and the radius.
    pour: vec4<f32>,
    // xyz: m/s. w: how many particles this tick.
    way: vec4<f32>,
    // x: how much of what the grid smooths out of its motion it keeps. y:
    // what's left of its speed along what's solid, an iteration. z: 1 if a
    // film of it runs off what it's on.
    feel: vec4<f32>,
};

struct Particle {
    // In cells. w: its volume over what it is at rest; 0 for a dead one.
    x: vec4<f32>,
    // Cells a substep. w: packed, how much air is in it and how crowded
    // it is.
    d: vec4<f32>,
    // How that changes round it, and in w, packed, how it's strained.
    // (What yields; what flows has in c1.w and c2.w what the grid smoothed
    // out of its motion, and how much it's a film on something.)
    c0: vec4<f32>,
    c1: vec4<f32>,
    c2: vec4<f32>,
};

struct Parcel {
    // World metres. w: how much air is in it.
    x: vec4<f32>,
    // m/s. w: 0 none, 1 falling water, 2 spray it threw up, 3 and up to 4
    // what a stream threw up where it struck something, and in `x.w` how
    // high that was; what's over 3 is how big it is.
    v: vec4<f32>,
};

@group(0) @binding(0) var<uniform> p: Liquid;
@group(0) @binding(1) var<storage, read_write> parts: array<Particle>;
@group(0) @binding(2) var<storage, read_write> grid: array<atomic<i32>>;
@group(0) @binding(3) var<storage, read_write> vel: array<vec4<f32>>;
// A node's way out of what's solid, and how far that is, in two cells.
@group(0) @binding(4) var<storage, read> solids: array<u32>;
// 0: particles. 1: the parcel written next. 2: parcels this tick. 3: how
// many there were before a pour. 4: the sort's. 5 and 6: as 1 and 2, of the
// drops strikes throw up. 8 on: the first parcel of each lip.
@group(0) @binding(5) var<storage, read_write> ctl: array<atomic<u32>>;
@group(0) @binding(6) var<storage, read_write> parcels: array<Parcel>;
// Columns of the box, one a node: the shallow water there (surface, m/s
// along x and z, bed), then the box's own (surface, m/s, foam). Then the
// lips: x, z and the way out; and depth, m/s and bed there.
@group(0) @binding(7) var<storage, read_write> ex: array<vec4<f32>>;
// A column's four of what fell on it this tick (volume, momentum along x
// and z, and down), and then its five of what's in it. Last, where the
// stream struck something (river_sim.wgsl's `react`): how many times, of
// each where, how hard, and m/s along x and z, and then which of them throw
// up drops.
@group(0) @binding(8) var<storage, read_write> hits: array<atomic<i32>>;

// Drops a strike throws up, room for strikes in a tick, and the most of them
// that do.
const DROPS: u32 = 8u;
const STRIKES: u32 = 1024u;
const CHOSEN: u32 = 160u;
// The fall's own parcels, before the strikes' drops: as many as the most that
// leave its lips (`LIPPED`) in longer than any takes to come down.
const FALLS: u32 = 131072u;
const LIPPED: u32 = 1248u;

// Where in `ctl` what draws the particles is (gpu/liquid.rs).
const DRAWN: i32 = 204;

const S: f32 = 262144.0;
const HIT: f32 = 1048576.0;
const G: f32 = 9.81;

fn columns_n() -> i32 {
    return p.n.x * p.n.z;
}

fn at(c: vec3<i32>) -> i32 {
    return (c.z * p.n.y + c.y) * p.n.x + c.x;
}

fn hash(a: u32, b: u32) -> u32 {
    var h = a * 0x8da6b343u ^ b * 0xd8163841u;
    h = (h ^ (h >> 15u)) * 0x2c1b3c6du;
    h = (h ^ (h >> 12u)) * 0x297a2d39u;
    return h ^ (h >> 15u);
}

fn random(a: u32, b: u32) -> f32 {
    return f32(hash(a, b) & 0xffffffu) / 16777216.0;
}

fn random3(a: u32, b: u32) -> vec3<f32> {
    return vec3<f32>(random(a, b), random(a, b + 77u), random(a, b + 154u));
}

fn noise(q: vec3<f32>) -> f32 {
    let i = vec3<i32>(floor(q));
    let f = fract(q);
    let u = f * f * (3.0 - 2.0 * f);
    var sum = 0.0;
    for (var k = 0; k < 8; k++) {
        let o = vec3<i32>(k & 1, (k >> 1u) & 1, k >> 2u);
        let c = i + o;
        let h = random(bitcast<u32>(c.x) * 7919u + bitcast<u32>(c.y), bitcast<u32>(c.z) + 401u);
        let w = mix(1.0 - u, u, vec3<f32>(o));
        sum += w.x * w.y * w.z * (h * 2.0 - 1.0);
    }
    return sum;
}

// The way out of what's solid at `q`, in cells, and how far in cells: less
// than 0 within it.
fn solid_at(q: vec3<f32>) -> vec4<f32> {
    let n = vec3<i32>(p.n.x, i32(p.fall.z), p.n.z);
    let b = vec3<i32>(floor(q));
    if (any(b < vec3<i32>(0)) || any(b >= n - 1)) {
        return vec4<f32>(0.0, 1.0, 0.0, 2.0);
    }
    let f = q - floor(q);
    var sum = vec4<f32>(0.0);
    for (var k = 0; k < 8; k++) {
        let o = vec3<i32>(k & 1, (k >> 1u) & 1, k >> 2u);
        let w = mix(1.0 - f, f, vec3<f32>(o));
        let c = b + o;
        sum += w.x * w.y * w.z * unpack4x8snorm(solids[(c.z * n.y + c.y) * n.x + c.x]);
    }
    return vec4<f32>(normalize(sum.xyz + vec3<f32>(0.0, 1e-4, 0.0)), sum.w * 2.0);
}

// How many cells a column is from the edge of the box.
fn from_edge(c: vec2<i32>) -> f32 {
    return f32(min(min(c.x, p.n.x - 1 - c.x), min(c.y, p.n.z - 1 - c.y)) - 3);
}

fn column_floor(bed: f32) -> f32 {
    return max(p.fall.w, bed);
}

// How many particles a column as deep as the shallow water has.
fn column_wants(near: vec4<f32>) -> f32 {
    let deep = near.x - column_floor(near.w);
    return select(0.0, deep / p.low.w * p.fluid.w, deep > 0.02);
}

// --- Parcels ---------------------------------------------------------------

@compute @workgroup_size(64)
fn begin(@builtin(global_invocation_id) id: vec3<u32>) {
    if (i32(id.x) < columns_n() * 4) {
        atomicStore(&hits[id.x], 0);
    }
}

// How many parcels leave each lip this tick.
@compute @workgroup_size(1)
fn lips() {
    let lip = 2 * columns_n();
    var sum = 0u;
    // It heaves as a whole, too, which is what sends waves out.
    let heave = 1.0 + 0.35 * noise(vec3<f32>(p.step.w * 1.7, 5.0, 77.0));
    for (var i = 0; i < p.more.y; i++) {
        let s = ex[lip + i];
        let w = ex[lip + p.more.y + i];
        atomicStore(&ctl[8 + i], sum);
        let run = max(dot(w.yz, s.zw), 0.0);
        // It comes in tongues.
        let across = dot(s.xy, vec2<f32>(-s.w, s.z));
        let beat = 1.0 + 0.45 * noise(vec3<f32>(across * 1.4, p.step.w * 1.9, 3.0))
            + 0.4 * noise(vec3<f32>(across * 3.7, p.step.w * 4.1, 9.0));
        let out = w.x * run * 0.125 * p.step.z / p.fall.x * max(beat, 0.1) * heave;
        sum += min(u32(out + random(u32(i) + 31u, u32(p.more.x))), 40u);
    }
    sum = min(sum, LIPPED);
    atomicStore(&ctl[8 + p.more.y], sum);
    atomicStore(&ctl[1], (atomicLoad(&ctl[1]) + atomicLoad(&ctl[2])) % FALLS);
    atomicStore(&ctl[2], sum);
    // Drops off stones go round by themselves: however many there are, none
    // takes the place of what's still falling.
    let drops = min(u32(atomicLoad(&hits[9 * columns_n()])), CHOSEN) * DROPS;
    let others = max(u32(p.more.w), FALLS + 1u) - FALLS;
    atomicStore(&ctl[5], (atomicLoad(&ctl[5]) + atomicLoad(&ctl[6])) % others);
    atomicStore(&ctl[6], drops);
}

fn strike(i: u32, k: i32) -> f32 {
    return bitcast<f32>(atomicLoad(&hits[9 * columns_n() + 1 + 6 * i32(i) + k]));
}

// Where the `n`th strike that throws up drops is noted.
fn chosen(n: u32) -> i32 {
    return 9 * columns_n() + 1 + i32(6u * STRIKES + n);
}

// What a strike's place in the order is by: where it is and the tick, not
// which came first, or no two runs would be the same.
fn strike_key(i: u32) -> vec3<u32> {
    let x = bitcast<u32>(strike(i, 0));
    let z = bitcast<u32>(strike(i, 2));
    return vec3<u32>(hash(x ^ u32(p.more.x), z), x, z);
}

@compute @workgroup_size(64)
fn choose(@builtin(global_invocation_id) id: vec3<u32>) {
    let count = min(u32(atomicLoad(&hits[9 * columns_n()])), STRIKES);
    if (id.x >= count) {
        return;
    }
    let own = strike_key(id.x);
    var before = 0u;
    for (var i = 0u; i < count; i++) {
        let k = strike_key(i);
        if (k.x < own.x || (k.x == own.x && (k.y < own.y || (k.y == own.y && k.z < own.z)))) {
            before++;
        }
    }
    if (before < CHOSEN) {
        atomicStore(&hits[chosen(before)], i32(id.x));
    }
}

@compute @workgroup_size(64)
fn emit(@builtin(global_invocation_id) id: vec3<u32>) {
    let own = atomicLoad(&ctl[2]);
    if (id.x >= own + atomicLoad(&ctl[6])) {
        return;
    }
    if (id.x >= own) {
        let n = id.x - own;
        let from_strike = u32(atomicLoad(&hits[chosen(n / DROPS)]));
        let at = vec4<f32>(
            strike(from_strike, 0), strike(from_strike, 1), strike(from_strike, 2), strike(from_strike, 3)
        );
        let v = vec3<f32>(strike(from_strike, 4), 0.0, strike(from_strike, 5));
        let seed = hash(bitcast<u32>(at.x) ^ u32(p.more.x), bitcast<u32>(at.z) + n % DROPS);
        let r = random3(seed, 3u);
        let q = random3(seed, 13u);
        let hard = at.w;
        let round = 6.2832 * r.x;
        let out = hard * (0.15 + 0.5 * r.y);
        var drop: Parcel;
        drop.x = vec4<f32>(at.xyz + (q - 0.5) * vec3<f32>(0.09, 0.02, 0.09), at.y);
        drop.v = vec4<f32>(
            vec3<f32>(0.45 * v.x, 0.0, 0.45 * v.z) + vec3<f32>(cos(round) * out, hard * (0.35 + 0.95 * r.z * r.z), sin(round) * out),
            3.0 + 0.98 * q.y
        );
        parcels[FALLS + (atomicLoad(&ctl[5]) + n) % (u32(p.more.w) - FALLS)] = drop;
        return;
    }
    var i = 0;
    while (i < p.more.y - 1 && atomicLoad(&ctl[9 + i]) <= id.x) {
        i++;
    }
    let lip = 2 * columns_n();
    let s = ex[lip + i];
    let w = ex[lip + p.more.y + i];
    let seed = hash(id.x, u32(p.more.x));
    let r = random3(seed, 1u);
    let side = vec2<f32>(-s.w, s.z);
    let along = dot(w.yz, s.zw);
    let at = s.xy + side * ((r.x - 0.5) * 0.15) + s.zw * (r.y * along * p.step.z);
    // Water that left together stays together: it draws into strands as
    // it falls, and they come apart into tongues.
    let across = dot(at, side);
    let q = vec3<f32>(across, p.step.w, 0.0);
    let e = 0.12;
    let strand = vec3<f32>(3.1, 1.3, 1.0);
    let fine = vec3<f32>(9.0, 3.7, 1.0);
    let pull = 0.17 * (noise((q + vec3<f32>(e, 0.0, 0.0)) * strand) - noise((q - vec3<f32>(e, 0.0, 0.0)) * strand)) / (2.0 * e * 3.1)
        + 0.10 * (noise((q + vec3<f32>(e * 0.3, 0.0, 5.0)) * fine) - noise((q - vec3<f32>(e * 0.3, 0.0, -5.0)) * fine)) / (0.6 * e * 9.0);
    let push = 0.28 * noise(vec3<f32>(across * 2.2, p.step.w * 3.1, 21.0))
        + 0.12 * noise(vec3<f32>(across * 7.0, p.step.w * 8.0, 33.0));
    let scatter = (random3(seed, 9u) - 0.5) * vec3<f32>(0.16, 0.12, 0.16);
    let v = w.yz + side * pull + s.zw * (max(0.55 - along, 0.0) + push);
    // Some leaves it a little faster than what's before it: on the way
    // down that catches up, and comes down in bunches.
    let bunch = 0.75 * noise(vec3<f32>(across * 2.6, p.step.w * 5.0, 51.0))
        + 0.4 * noise(vec3<f32>(across * 6.5, p.step.w * 10.0, 63.0));
    var out: Parcel;
    // The top of it runs on fastest, and the bed holds back the rest.
    out.x = vec4<f32>(at.x, w.w + 0.01 + r.z * w.x, at.y, 0.03 + 0.1 * random(seed, 5u));
    out.v = vec4<f32>(vec3<f32>(v.x, 0.0, v.y) * mix(0.8, 1.12, r.z) + vec3<f32>(0.0, bunch, 0.0) + scatter, 1.0);
    parcels[(atomicLoad(&ctl[1]) + id.x) % FALLS] = out;
}

// The stream's strikes are taken.
@compute @workgroup_size(1)
fn struck() {
    atomicStore(&hits[9 * columns_n()], 0);
}

fn land(c: vec2<i32>, v: vec3<f32>, volume: f32) {
    let k = 4 * (c.y * p.n.x + c.x);
    atomicAdd(&hits[k], i32(volume * HIT));
    atomicAdd(&hits[k + 1], i32(volume * v.x * HIT));
    atomicAdd(&hits[k + 2], i32(volume * v.z * HIT));
    atomicAdd(&hits[k + 3], i32(volume * max(-v.y, 0.0) * HIT));
}

@compute @workgroup_size(64)
fn fall(@builtin(global_invocation_id) id: vec3<u32>) {
    if (i32(id.x) >= p.more.w) {
        return;
    }
    var o = parcels[id.x];
    if (o.v.w == 0.0) {
        return;
    }
    let dt = p.step.z;
    if (o.v.w >= 3.0) {
        var v = o.v.xyz;
        v.y -= G * dt;
        v *= 1.0 - 0.25 * dt * length(v);
        let x = o.x.xyz + v * dt;
        // The stream it falls back into runs on down.
        if (v.y < 0.0 && x.y < o.x.w - 0.12) {
            o.v.w = 0.0;
        } else {
            o.v = vec4<f32>(v, o.v.w);
        }
        o.x = vec4<f32>(x, o.x.w);
        parcels[id.x] = o;
        return;
    }
    let seed = hash(id.x, u32(p.more.x) + 7u);
    let speed = length(o.v.xyz);
    let air = o.x.w;
    var v = o.v.xyz;
    v.y -= G * dt;
    v -= v * (speed * (0.006 + 0.03 * air * air) * dt);
    // The air it drags along shakes it.
    let q = o.x.xyz * 1.7 - vec3<f32>(0.0, p.step.w * 1.5, 0.0);
    let shake = vec3<f32>(noise(q), 0.3 * noise(q + 40.0), noise(q + 80.0))
        + 0.7 * vec3<f32>(noise(q * 3.1 + 7.0), 0.0, noise(q * 3.1 + 27.0));
    v += shake * (0.55 * smoothstep(1.0, 8.0, speed) * dt * 4.0 * (0.3 + air));
    var x = o.x.xyz + v * dt;
    o.x.w = min(air + dt * 0.055 * speed * (1.0 - air), 1.0);

    let cell = (x - p.low.xyz) / p.low.w;
    let wall = solid_at(cell);
    if (wall.w < 0.25) {
        let into = dot(v, wall.xyz);
        if (into < 0.0) {
            // Down the rock, or off it in drops.
            let off = random(seed, 3u);
            v -= wall.xyz * (into * (1.0 + 0.35 * off * off));
            v *= 1.0 - 0.03 * min(-into, 3.0);
            v += (random3(seed, 11u) - 0.5) * (0.22 * min(-into, 4.0));
            o.x.w = min(o.x.w + 0.04 * min(-into, 3.0), 1.0);
        }
        x += wall.xyz * (min(0.25 - wall.w, 0.5) * p.low.w);
    }
    o.x = vec4<f32>(x, o.x.w);
    o.v = vec4<f32>(v, o.v.w);

    let c = vec2<i32>(round(cell.xz));
    let inside = all(c >= vec2<i32>(3)) && all(c < p.n.xz - 3);
    if (!inside || x.y < p.low.y) {
        // What's left of it lands on the nearest column there is.
        if (x.y < p.low.y + 0.5) {
            if (o.v.w == 1.0) {
                land(clamp(c, vec2<i32>(3), p.n.xz - 4), v, p.fall.x);
            }
            o.v.w = 0.0;
        }
        parcels[id.x] = o;
        return;
    }
    let k = c.y * p.n.x + c.x;
    let near = ex[k];
    var surface = near.x;
    let within = p.more.z == 2 && from_edge(c) > 5.0;
    if (within) {
        surface = ex[columns_n() + k].x;
    }
    // The stream it came from, over the cliff, isn't what it falls into.
    if (x.y < surface && surface > near.w + 0.03 && surface < p.fall.w + 2.6) {
        if (o.v.w == 1.0) {
            var took = false;
            if (within) {
                // One of so many parcels becomes a particle of as much.
                took = true;
                if (random(seed, 23u) * p.fall.y < 1.0) {
                    let i = atomicAdd(&ctl[0], 1u);
                    if (i32(i) < p.n.w) {
                        var n: Particle;
                        n.x = vec4<f32>(cell, 1.0);
                        n.d = vec4<f32>(
                            v * (p.step.y / p.low.w), bitcast<f32>(pack2x16unorm(vec2<f32>(max(o.x.w, 0.5), 0.0)))
                        );
                        n.c0.w = random(seed, 29u);
                        parts[i] = n;
                    }
                }
                // The lake's foam over it hears how hard it came down.
                atomicAdd(&hits[4 * k + 3], i32(p.fall.x * max(-v.y, 0.0) * HIT));
            }
            if (!took) {
                land(c, v, p.fall.x);
            }
        }
        // Some of it flies up again in drops.
        let r = random3(seed, 41u);
        if (o.v.w == 1.0 && r.x < 0.55) {
            let round = 6.2832 * random(seed, 47u);
            let up = 0.7 + 3.6 * r.y * r.y;
            let out = 0.35 + 1.5 * r.z * r.z;
            o.v = vec4<f32>(cos(round) * out + 0.15 * v.x, up, sin(round) * out + 0.15 * v.z, 2.0);
            o.x = vec4<f32>(x.x, surface + 0.02, x.z, 1.0);
        } else {
            o.v.w = 0.0;
        }
    }
    parcels[id.x] = o;
}

// --- The box ---------------------------------------------------------------

@compute @workgroup_size(256)
fn clear(@builtin(global_invocation_id) id: vec3<u32>, @builtin(num_workgroups) nw: vec3<u32>) {
    let i = id.y * nw.x * 256u + id.x;
    if (i < arrayLength(&grid)) {
        atomicStore(&grid[i], 0);
    }
}

fn weights(f: vec3<f32>) -> array<vec3<f32>, 3> {
    return array<vec3<f32>, 3>(
        0.5 * (1.5 - f) * (1.5 - f), 0.75 - (f - 1.0) * (f - 1.0), 0.5 * (f - 0.5) * (f - 0.5)
    );
}

// The part of a symmetric strain that isn't growth, kept in three words.
struct Strain {
    diagonal: vec3<f32>,
    // xy, yz, zx.
    across: vec3<f32>,
};

const MOST_STRAIN: f32 = 0.5;

fn strain_of(q: Particle) -> Strain {
    let a = unpack2x16snorm(bitcast<u32>(q.c0.w)) * MOST_STRAIN;
    let b = unpack2x16snorm(bitcast<u32>(q.c1.w)) * MOST_STRAIN;
    let c = unpack2x16snorm(bitcast<u32>(q.c2.w)) * MOST_STRAIN;
    return Strain(vec3<f32>(a, b.x), vec3<f32>(b.y, c));
}

// What's strained `e` and then goes as `D`, and not past where it yields.
fn strained(e: Strain, D: mat3x3<f32>) -> Strain {
    let third = (D[0][0] + D[1][1] + D[2][2]) / 3.0;
    var s = e;
    // Turned as it turns.
    let w = 0.5 * vec3<f32>(D[0][1] - D[1][0], D[1][2] - D[2][1], D[2][0] - D[0][2]);
    let d = e.diagonal;
    let a = e.across;
    s.diagonal += 2.0 * vec3<f32>(w.z * a.z - w.x * a.x, w.x * a.x - w.y * a.y, w.y * a.y - w.z * a.z);
    s.across += vec3<f32>(w.x * (d.x - d.y), w.y * (d.y - d.z), w.z * (d.z - d.x));
    s.diagonal += vec3<f32>(D[0][0], D[1][1], D[2][2]) - third;
    s.across += 0.5 * vec3<f32>(D[0][1] + D[1][0], D[1][2] + D[2][1], D[2][0] + D[0][2]);
    let size = sqrt(dot(s.diagonal, s.diagonal) + 2.0 * dot(s.across, s.across));
    let keep = min(1.0, p.fluid.y / max(size, 1e-6));
    s.diagonal *= keep;
    s.across *= keep;
    return s;
}

fn scatter(q: Particle, D: mat3x3<f32>) {
    let base = vec3<i32>(floor(q.x.xyz - 0.5));
    let f = q.x.xyz - vec3<f32>(base);
    let w = weights(f);
    for (var c = 0; c < 3; c++) {
        for (var b = 0; b < 3; b++) {
            for (var a = 0; a < 3; a++) {
                let m = w[a].x * w[b].y * w[c].z;
                let off = vec3<f32>(vec3<i32>(a, b, c)) - f;
                let mv = m * (q.d.xyz + D * off);
                let k = 4 * at(base + vec3<i32>(a, b, c));
                atomicAdd(&grid[k], i32(mv.x * S));
                atomicAdd(&grid[k + 1], i32(mv.y * S));
                atomicAdd(&grid[k + 2], i32(mv.z * S));
                atomicAdd(&grid[k + 3], i32(m * S));
            }
        }
    }
}

// Its motion and nothing else, to see what the grid makes of that.
@compute @workgroup_size(64)
fn p2g_plain(@builtin(global_invocation_id) id: vec3<u32>, @builtin(num_workgroups) nw: vec3<u32>) {
    let i = id.y * nw.x * 64u + id.x;
    if (i >= atomicLoad(&ctl[0]) || i32(i) >= p.n.w) {
        return;
    }
    let q = parts[i];
    if (q.x.w != 0.0) {
        scatter(q, mat3x3<f32>(q.c0.xyz, q.c1.xyz, q.c2.xyz));
    }
}

@compute @workgroup_size(64)
fn p2g(@builtin(global_invocation_id) id: vec3<u32>, @builtin(num_workgroups) nw: vec3<u32>) {
    let i = id.y * nw.x * 64u + id.x;
    if (i >= atomicLoad(&ctl[0]) || i32(i) >= p.n.w) {
        return;
    }
    let q = parts[i];
    if (q.x.w == 0.0) {
        return;
    }
    var D = mat3x3<f32>(q.c0.xyz, q.c1.xyz, q.c2.xyz);
    if (p.fluid.y > 0.0) {
        // It springs back from what it hasn't yielded to.
        let s = strained(strain_of(q), D);
        let k = 0.6;
        D[0] -= k * vec3<f32>(s.diagonal.x, s.across.x, s.across.z);
        D[1] -= k * vec3<f32>(s.across.x, s.diagonal.y, s.across.y);
        D[2] -= k * vec3<f32>(s.across.z, s.across.y, s.diagonal.z);
    }
    let shear = D + transpose(D);
    D = D - (0.5 * p.fluid.x) * shear;
    let trace = D[0][0] + D[1][1] + D[2][2];
    let grow = clamp(p.fluid.z * (1.0 / q.x.w - trace - 1.0) / 3.0, -0.25, 0.25);
    D[0][0] += grow;
    D[1][1] += grow;
    D[2][2] += grow;
    scatter(q, D);
}

@compute @workgroup_size(4, 4, 4)
fn solve_plain(@builtin(global_invocation_id) id: vec3<u32>) {
    let c = vec3<i32>(id);
    if (any(c >= p.n.xyz)) {
        return;
    }
    let i = at(c);
    let m = f32(atomicLoad(&grid[4 * i + 3])) / S;
    vel[i] = vec4<f32>(vec3<f32>(
        f32(atomicLoad(&grid[4 * i])), f32(atomicLoad(&grid[4 * i + 1])), f32(atomicLoad(&grid[4 * i + 2]))
    ) / S / max(m, 1e-4), 0.0);
}

// What each has that the grid hasn't: it would be lost to it every time.
@compute @workgroup_size(64)
fn g2p_plain(@builtin(global_invocation_id) id: vec3<u32>, @builtin(num_workgroups) nw: vec3<u32>) {
    let i = id.y * nw.x * 64u + id.x;
    if (i >= atomicLoad(&ctl[0]) || i32(i) >= p.n.w) {
        return;
    }
    let q = parts[i];
    if (q.x.w == 0.0) {
        return;
    }
    let base = vec3<i32>(floor(q.x.xyz - 0.5));
    let w = weights(q.x.xyz - vec3<f32>(base));
    var d = vec3<f32>(0.0);
    for (var c = 0; c < 3; c++) {
        for (var b = 0; b < 3; b++) {
            for (var a = 0; a < 3; a++) {
                d += w[a].x * w[b].y * w[c].z * vel[at(base + vec3<i32>(a, b, c))].xyz;
            }
        }
    }
    let own = q.d.xyz - d;
    parts[i].c1.w = bitcast<f32>(pack2x16float(own.xy));
    parts[i].c2.w = bitcast<f32>(pack2x16float(vec2<f32>(own.z, 0.0)));
}

@compute @workgroup_size(4, 4, 4)
fn solve(@builtin(global_invocation_id) id: vec3<u32>) {
    let c = vec3<i32>(id);
    if (any(c >= p.n.xyz)) {
        return;
    }
    let i = at(c);
    let m = f32(atomicLoad(&grid[4 * i + 3])) / S;
    var v = vec3<f32>(0.0);
    if (m > 1e-4) {
        v = vec3<f32>(
            f32(atomicLoad(&grid[4 * i])), f32(atomicLoad(&grid[4 * i + 1])), f32(atomicLoad(&grid[4 * i + 2]))
        ) / S / m;
        let wall = unpack4x8snorm(solids[at_solid(c)]);
        if (wall.w < 0.0) {
            let n = normalize(wall.xyz + vec3<f32>(0.0, 1e-4, 0.0));
            v -= n * min(dot(v, n), 0.0);
            v *= p.feel.y;
        }
        if (p.more.z == 2) {
            // Out toward its edge it's the lake's.
            let d = from_edge(c.xz);
            let pull = 1.0 - smoothstep(0.0, 3.5, d);
            if (pull > 0.0) {
                let near = ex[c.z * p.n.x + c.x];
                let goes = near.yz * (p.step.y / p.low.w);
                v = vec3<f32>(mix(v.x, goes.x, pull), v.y * (1.0 - 0.3 * pull), mix(v.z, goes.y, pull));
            }
        }
        let lo = vec3<f32>(3 - c);
        let hi = vec3<f32>(p.n.xyz - 4 - c);
        v = clamp(v, min(lo, vec3<f32>(8.0)), max(hi, vec3<f32>(-8.0)));
        v = clamp(v, vec3<f32>(-1.5), vec3<f32>(1.5));
    }
    vel[i] = vec4<f32>(v, m / p.fluid.w);
}

fn at_solid(c: vec3<i32>) -> i32 {
    return (c.z * i32(p.fall.z) + c.y) * p.n.x + c.x;
}

fn gathered(i: u32, last: bool) {
    if (i >= atomicLoad(&ctl[0]) || i32(i) >= p.n.w) {
        return;
    }
    var q = parts[i];
    if (q.x.w == 0.0) {
        return;
    }
    let base = vec3<i32>(floor(q.x.xyz - 0.5));
    let f = q.x.xyz - vec3<f32>(base);
    let w = weights(f);
    var d = vec3<f32>(0.0);
    var B = mat3x3<f32>();
    var rho = 0.0;
    var thins = vec2<f32>(0.0);
    var own = vec3<f32>(0.0);
    if (p.feel.x > 0.0) {
        own = vec3<f32>(unpack2x16float(bitcast<u32>(q.c1.w)), unpack2x16float(bitcast<u32>(q.c2.w)).x);
    }
    let middle = vel[at(base + 1)].w;
    for (var c = 0; c < 3; c++) {
        for (var b = 0; b < 3; b++) {
            for (var a = 0; a < 3; a++) {
                let m = w[a].x * w[b].y * w[c].z;
                let g = vel[at(base + vec3<i32>(a, b, c))];
                let off = vec3<f32>(vec3<i32>(a, b, c)) - f;
                let wv = m * g.xyz;
                d += wv;
                rho += m * g.w;
                // Past the sides of the box there's none, but none goes there.
                let k = base + vec3<i32>(a, b, c);
                if (last && all(k.xz >= vec2<i32>(3)) && all(k.xz < p.n.xz - 3)) {
                    thins += m * (g.w - middle) * off.xz;
                }
                B += mat3x3<f32>(wv * off.x, wv * off.y, wv * off.z);
            }
        }
    }
    B = B * 4.0;
    var strain = vec3<f32>(q.c0.w, q.c1.w, q.c2.w);
    if (last && p.fluid.y > 0.0) {
        let s = strained(strain_of(q), B);
        let a = s.diagonal / MOST_STRAIN;
        let b = s.across / MOST_STRAIN;
        strain = bitcast<vec3<f32>>(vec3<u32>(
            pack2x16snorm(a.xy), pack2x16snorm(vec2<f32>(a.z, b.x)), pack2x16snorm(b.yz)
        ));
    }
    q.c0 = vec4<f32>(B[0], strain.x);
    q.c1 = vec4<f32>(B[1], strain.y);
    q.c2 = vec4<f32>(B[2], strain.z);
    if (last) {
        // What it's crowded into is its volume: what's worked out step by
        // step is lost little by little. Beside what's solid only part of
        // what's around it can hold any. With room to spare it doesn't push.
        let on = solid_at(q.x.xyz);
        let open = 0.5 + 0.5 * tanh(1.2 * max(on.w, 0.0));
        if (p.feel.z > 0.0) {
            // A film thinner than the grid has no slope there to run down;
            // it goes as shallow water does, to where there's less.
            let film = smoothstep(0.6, 0.9, on.y) * (1.0 - smoothstep(0.8, 1.6, on.w))
                * (1.0 - smoothstep(0.7, 1.0, rho / open));
            let push = -thins * (4.0 * p.step.x * film / open);
            d += vec3<f32>(push.x, 0.0, push.y);
            strain.z = bitcast<f32>(pack2x16float(vec2<f32>(0.0, film)));
            q.c2.w = strain.z;
            rho /= mix(1.0, open, smoothstep(0.6, 0.9, on.y));
            q.x.w = mix(q.x.w, min(1.0 / max(rho, 1e-3), 1.0), 0.2);
        } else {
            q.x.w = mix(q.x.w, min(open / max(rho, 1e-3), 1.0), 0.2);
        }
    }
    var air = unpack2x16unorm(bitcast<u32>(q.d.w)).x;
    if (last) {
        q.x.w = clamp(q.x.w * (1.0 + B[0][0] + B[1][1] + B[2][2]), 0.05, 1.05);
        var x = q.x.xyz + d;
        if (p.more.z == 2) {
            // Torn about by the surface it takes air in, which rises and
            // is gone.
            let torn = length(B[0]) + length(B[1]) + length(B[2]);
            let open = 1.0 - smoothstep(0.55, 0.95, rho);
            air += (1.0 - air) * p.step.y * 6.0 * max(torn - 0.08, 0.0) * (0.25 + open);
            air *= 1.0 - p.step.y * mix(0.9, 1.4, open);
            x.y += air * 0.28 * p.step.y / p.low.w * smoothstep(0.5, 0.9, rho);
        }
        if (p.more.z == 0) {
            // In a box by itself, `fall.x` is how readily it froths.
            let torn = length(B[0]) + length(B[1]) + length(B[2]);
            air += (1.0 - air) * p.fall.x * p.step.y * 5.0 * max(torn - 0.3, 0.0);
            air *= 1.0 - p.step.y * 2.2;
        }
        x = clamp(x, vec3<f32>(2.0), vec3<f32>(p.n.xyz) - 3.0);
        let wall = solid_at(x);
        if (wall.w < -0.2) {
            x += wall.xyz * min(-0.2 - wall.w, 0.5);
            x = clamp(x, vec3<f32>(2.0), vec3<f32>(p.n.xyz) - 3.0);
        }
        if (p.more.z == 2) {
            // Where the lake has less than the box, some of it goes.
            let c = vec2<i32>(round(x.xz));
            if (from_edge(c) < 3.0) {
                let k = c.y * p.n.x + c.x;
                let has = f32(atomicLoad(&hits[4 * columns_n() + 5 * k])) / 256.0;
                let over = has - column_wants(ex[k]);
                let seed = hash(bitcast<u32>(x.x) ^ bitcast<u32>(x.z), bitcast<u32>(x.y) + u32(p.more.x));
                let out = clamp(over / max(has, 1.0), 0.0, 1.0) * 0.12;
                if (random(seed, 3u) < out) {
                    q.x.w = 0.0;
                }
            }
        }
        q.x = vec4<f32>(x, q.x.w);
        d += own * p.feel.x;
        d.y -= p.step.x;
    }
    q.d = vec4<f32>(d, bitcast<f32>(pack2x16unorm(vec2<f32>(air, min(rho * 0.5, 1.0)))));
    parts[i] = q;
}

@compute @workgroup_size(64)
fn g2p(@builtin(global_invocation_id) id: vec3<u32>, @builtin(num_workgroups) nw: vec3<u32>) {
    gathered(id.y * nw.x * 64u + id.x, false);
}

@compute @workgroup_size(64)
fn g2p_last(@builtin(global_invocation_id) id: vec3<u32>, @builtin(num_workgroups) nw: vec3<u32>) {
    gathered(id.y * nw.x * 64u + id.x, true);
}

// --- With the lake ---------------------------------------------------------

// Puts `count` particles into column `c`, going as the lake does there.
fn put(c: vec2<i32>, count: i32, near: vec4<f32>) {
    let low = (column_floor(near.w) - p.low.y) / p.low.w;
    let high = (near.x - p.low.y) / p.low.w;
    let first = atomicAdd(&ctl[0], u32(count));
    for (var i = 0; i < count; i++) {
        let to = first + u32(i);
        if (i32(to) >= p.n.w) {
            return;
        }
        let r = random3(hash(u32(c.y * p.n.x + c.x), u32(p.more.x)), u32(i) * 3u + 5u);
        // Spread up the column evenly.
        let up = (f32(i) + r.y) / f32(count);
        var n: Particle;
        n.x = vec4<f32>(f32(c.x) + r.x - 0.5, mix(low, high, up), f32(c.y) + r.z - 0.5, 1.0);
        n.d = vec4<f32>(near.y * p.step.y / p.low.w, 0.0, near.z * p.step.y / p.low.w, 0.0);
        // What it's known by, for drawing it.
        n.c0.w = r.x;
        parts[to] = n;
    }
}

@compute @workgroup_size(8, 8)
fn fill(@builtin(global_invocation_id) id: vec3<u32>) {
    let c = vec2<i32>(id.xy);
    if (any(c < vec2<i32>(3)) || any(c >= p.n.xz - 3)) {
        return;
    }
    let near = ex[c.y * p.n.x + c.x];
    put(c, i32(round(column_wants(near))), near);
}

// Where the lake has more than the box at its edge, some comes in.
@compute @workgroup_size(8, 8)
fn trade(@builtin(global_invocation_id) id: vec3<u32>) {
    let c = vec2<i32>(id.xy);
    if (any(c < vec2<i32>(3)) || any(c >= p.n.xz - 3) || from_edge(c) >= 3.0) {
        return;
    }
    let k = c.y * p.n.x + c.x;
    let near = ex[k];
    let has = f32(atomicLoad(&hits[4 * columns_n() + 5 * k])) / 256.0;
    let lacks = (column_wants(near) - has) * 0.12;
    let count = min(i32(lacks + random(u32(k), u32(p.more.x) + 99u)), 6);
    if (lacks > 0.0 && count > 0) {
        put(c, count, near);
    }
}

@compute @workgroup_size(64)
fn empty_columns(@builtin(global_invocation_id) id: vec3<u32>) {
    if (i32(id.x) < columns_n() * 5) {
        atomicStore(&hits[4 * columns_n() + i32(id.x)], 0);
    }
}

@compute @workgroup_size(64)
fn count_columns(@builtin(global_invocation_id) id: vec3<u32>, @builtin(num_workgroups) nw: vec3<u32>) {
    let i = id.y * nw.x * 64u + id.x;
    if (i >= atomicLoad(&ctl[0]) || i32(i) >= p.n.w) {
        return;
    }
    let q = parts[i];
    let packed = unpack2x16unorm(bitcast<u32>(q.d.w));
    let c = vec2<i32>(round(q.x.xz));
    let column = c.y * p.n.x + c.x;
    // Drops in the air over it aren't its water yet.
    let surface = (ex[columns_n() + column].x - p.low.y) / p.low.w;
    if (q.x.w == 0.0 || (packed.y * 2.0 < 0.35 && q.x.y > surface + 1.0)) {
        return;
    }
    let k = 4 * columns_n() + 5 * column;
    atomicAdd(&hits[k], 256);
    atomicAdd(&hits[k + 1], i32(q.d.x * 65536.0));
    atomicAdd(&hits[k + 2], i32(q.d.z * 65536.0));
    // Its foam is the air near the top.
    let top = smoothstep(surface - 3.5, surface - 0.5, q.x.y);
    atomicAdd(&hits[k + 3], i32(packed.x * top * 4096.0));
    atomicAdd(&hits[k + 4], i32(top * 4096.0));
}

@compute @workgroup_size(8, 8)
fn columns(@builtin(global_invocation_id) id: vec3<u32>) {
    let c = vec2<i32>(id.xy);
    if (any(c >= p.n.xz)) {
        return;
    }
    let here = c.y * p.n.x + c.x;
    var sum = array<f32, 5>();
    var wide = 0.0;
    var level = 0.0;
    for (var z = -1; z <= 1; z++) {
        for (var x = -1; x <= 1; x++) {
            let o = c + vec2<i32>(x, z);
            if (any(o < vec2<i32>(3)) || any(o >= p.n.xz - 3)) {
                continue;
            }
            let k = o.y * p.n.x + o.x;
            let near = ex[k];
            if (near.x - near.w < 0.02) {
                continue;
            }
            let w = f32((2 - abs(x)) * (2 - abs(z)));
            let count = f32(atomicLoad(&hits[4 * columns_n() + 5 * k])) / 256.0;
            level += w * (column_floor(near.w) + count / p.fluid.w * p.low.w);
            wide += w;
            for (var i = 0; i < 5; i++) {
                sum[i] += w * f32(atomicLoad(&hits[4 * columns_n() + 5 * k + i]));
            }
        }
    }
    let near = ex[here];
    if (wide == 0.0) {
        ex[columns_n() + here] = vec4<f32>(near.x, 0.0, 0.0, 0.0);
        return;
    }
    let count = max(sum[0] / 256.0, 1.0);
    let goes = vec2<f32>(sum[1], sum[2]) / 65536.0 / count * p.low.w / p.step.y;
    let foam = sum[3] / max(sum[4], 4096.0);
    ex[columns_n() + here] = mix(
        ex[columns_n() + here], vec4<f32>(level / wide, goes, foam), 0.5
    );
}

// --- By itself -------------------------------------------------------------

@compute @workgroup_size(64)
fn pour(@builtin(global_invocation_id) id: vec3<u32>) {
    let count = u32(p.way.w);
    if (id.x >= count) {
        return;
    }
    if (id.x == 0u) {
        atomicAdd(&ctl[0], count);
    }
    let to = atomicLoad(&ctl[3]) + id.x;
    if (i32(to) >= p.n.w) {
        return;
    }
    let seed = hash(id.x, u32(p.more.x));
    let r = random3(seed, 3u);
    let way = normalize(p.way.xyz);
    let side = normalize(cross(way, vec3<f32>(0.31, 0.17, 0.93)));
    let up = cross(side, way);
    let out = sqrt(r.x) * p.pour.w;
    let turn = 6.2832 * r.y;
    let world = p.pour.xyz + (side * cos(turn) + up * sin(turn)) * out + p.way.xyz * (r.z * p.step.z);
    var n: Particle;
    n.x = vec4<f32>((world - p.low.xyz) / p.low.w, 1.0);
    n.d = vec4<f32>(p.way.xyz * (p.step.y / p.low.w), 0.0);
    parts[to] = n;
}

// Notes how many there are, for `pour` to start from.
@compute @workgroup_size(1)
fn note() {
    atomicStore(&ctl[0], min(atomicLoad(&ctl[0]), u32(p.n.w)));
    atomicStore(&ctl[3], atomicLoad(&ctl[0]));
    // How they're drawn: corners, and then particles.
    atomicStore(&ctl[DRAWN], select(6u, 48u, p.more.z == 2));
    atomicStore(&ctl[DRAWN + 1], atomicLoad(&ctl[0]));
}

// Starts over: no parcels, no particles, and the box's columns the lake's.
@compute @workgroup_size(64)
fn wipe(@builtin(global_invocation_id) id: vec3<u32>, @builtin(num_workgroups) nw: vec3<u32>) {
    let i = id.y * nw.x * 64u + id.x;
    if (i < arrayLength(&parcels)) {
        parcels[i].v.w = 0.0;
    }
    if (i < 8u) {
        atomicStore(&ctl[i], 0u);
    }
    if (i < u32(columns_n())) {
        ex[u32(columns_n()) + i] = vec4<f32>(ex[i].xyz, 0.0);
    }
}
