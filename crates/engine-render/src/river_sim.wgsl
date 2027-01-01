// ---------------------------------------------------------------------------
// river_sim.wgsl — live water (ADR-0116): the shallow-water equations on
// grids nested round the camera, stepped by gpu/rivers.rs. Staggered: a
// cell holds its depth, and the speeds across its east and its south face.
// ---------------------------------------------------------------------------

struct Level {
    // xy: the world index of the grid's first cell, in its own cells. zw:
    // the same of the next coarser grid's.
    origin: vec4<i32>,
    // xy: how far the window moved, in cells, for `scroll`. z: cells on a
    // side. w: the bed's first value of this cell size.
    shift: vec4<i32>,
    // x: metres a cell. y: seconds a substep. z: seconds a tick. w: seconds
    // into the sim.
    step: vec4<f32>,
    // x: Manning's roughness. y: the lake's level. z: how hard turbulence
    // is stirred. w: 1 if there's a coarser grid round this one.
    bed: vec4<f32>,
    // The lake's rectangle: low x, z, high x, z.
    lake: vec4<f32>,
    // The world the bed covers: low x, z, metres on a side, and how many
    // cells of this size that is.
    world: vec4<f32>,
    // Each spring: x, z, radius, m³/s; none where the flow is 0.
    springs: array<vec4<f32>, 4>,
    // What falls in: x, z and the way it goes; then its m³/s, its width,
    // and how fast it goes on.
    falls: array<vec4<f32>, 4>,
};

@group(0) @binding(0) var<uniform> p: Level;
// x: depth. y, z: m/s across the east and south faces. w: the bed, and 1000
// more where it's the face of a cliff, which water leaves the grid by.
@group(0) @binding(1) var<storage, read> a: array<vec4<f32>>;
@group(0) @binding(2) var<storage, read_write> b: array<vec4<f32>>;
// x: foam. y: how churned up it is.
@group(0) @binding(3) var<storage, read> was: array<vec2<f32>>;
@group(0) @binding(4) var<storage, read_write> now: array<vec2<f32>>;
@group(0) @binding(5) var<storage, read> coarse: array<vec4<f32>>;
@group(0) @binding(6) var<storage, read> coarse_was: array<vec2<f32>>;
@group(1) @binding(0) var<storage, read> beds: array<f32>;
// The whole world's water, settled, at 25 cm: what a cell that comes into
// the coarsest grid starts from.
@group(1) @binding(1) var<storage, read> settled: array<vec4<f32>>;

// The box of liquid at the foot of a fall, and the lip over it, which
// liquid_sim.wgsl steps.
struct Foot {
    // xyz: where its node 0 is. w: metres a cell.
    low: vec4<f32>,
    // Columns along x and z, lips, and 0 for none, 1 if what falls lands
    // on this water and 2 if the box takes it.
    n: vec4<i32>,
};

@group(2) @binding(0) var<uniform> foot: Foot;
// As liquid_sim.wgsl's.
@group(2) @binding(1) var<storage, read_write> ex: array<vec4<f32>>;
@group(2) @binding(2) var<storage, read_write> hits: array<atomic<i32>>;
// Room for the times a tick the stream strikes what stands in it, for drops:
// 2.5 times the most seen at the lake.
const STRIKES: i32 = 1024;
const FINEST: f32 = 0.0625;

const G: f32 = 9.81;
const DRY: f32 = 0.004;
const CLIFF: f32 = 500.0;
const X = vec2<i32>(1, 0);
const Y = vec2<i32>(0, 1);

fn ix(c: vec2<i32>) -> i32 {
    let k = clamp(c, vec2<i32>(0), vec2<i32>(p.shift.z - 1));
    return k.y * p.shift.z + k.x;
}

fn floor_of(w: f32) -> f32 {
    return select(w, w - 1000.0, w > CLIFF);
}

fn place(c: vec2<i32>) -> vec2<f32> {
    return (vec2<f32>(p.origin.xy + c) + 0.5) * p.step.x;
}

// The depth a flow of `s` carries over a face: the surface it comes from,
// over the higher bed.
fn carried(s: f32, left: vec4<f32>, right: vec4<f32>) -> f32 {
    let bl = floor_of(left.w);
    let br = floor_of(right.w);
    return max(select(right.x + br, left.x + bl, s > 0.0) - max(bl, br), 0.0);
}

// What of `e` comes from `up` and goes on to `down`, second order where
// it's smooth and first where it isn't (van Leer).
fn limited(before: f32, up: f32, down: f32) -> f32 {
    let r = (up - before) * (down - up);
    if (r <= 0.0) {
        return up;
    }
    return up + r / (down - before);
}

// The speed across a cell's side `q` flows through, from the four speeds
// along the line of it.
fn upwind(q: f32, s0: f32, s1: f32, s2: f32, s3: f32) -> f32 {
    if (q > 0.0) {
        return limited(s0, s1, s2);
    }
    return limited(s3, s2, s1);
}

@compute @workgroup_size(8, 8)
fn momentum(@builtin(global_invocation_id) id: vec3<u32>) {
    let c = vec2<i32>(id.xy);
    let i = ix(c);
    let here = a[i];
    var out = here;
    let dx = p.step.x;
    let dt = p.step.y;
    let east = a[ix(c + X)];
    let south = a[ix(c + Y)];
    if (max(here.x, max(east.x, south.x)) < DRY) {
        b[i] = vec4<f32>(here.x, 0.0, 0.0, here.w);
        return;
    }
    let west = a[ix(c - X)];
    let north = a[ix(c - Y)];
    let most = 0.3 * dx / dt;
    let b0 = floor_of(here.w);
    for (var k = 0; k < 2; k++) {
        let first = k == 0;
        let e = select(Y, X, first);
        let t = select(X, Y, first);
        let next = select(south, east, first);
        let b1 = floor_of(next.w);
        let z0 = here.x + b0;
        let z1 = next.x + b1;
        let top = max(b0, b1);
        var s = select(here.z, here.y, first);
        if (any(c + e >= vec2<i32>(p.shift.z)) || max(z0, z1) - top < DRY) {
            s = 0.0;
        } else {
            // `n`: along the face's way; `m`: across it.
            let back = select(north, west, first);
            let far = a[ix(c + e + e)];
            let side0 = select(west, north, first);
            let side1 = select(east, south, first);
            let next0 = a[ix(c + e - t)];
            let sn = vec3<f32>(
                select(back.z, back.y, first), s, select(next.z, next.y, first)
            );
            let q_back = sn.x * carried(sn.x, back, here);
            let q_here = s * carried(s, here, next);
            let q_next = sn.z * carried(sn.z, next, far);
            let q0 = 0.5 * (q_back + q_here);
            let q1 = 0.5 * (q_here + q_next);
            let va0 = select(side0.y, side0.z, first);
            let va1 = select(next0.y, next0.z, first);
            let vb0 = select(here.y, here.z, first);
            let vb1 = select(next.y, next.z, first);
            let nextside = a[ix(c + e + t)];
            let qa = 0.5 * (va0 * carried(va0, side0, here) + va1 * carried(va1, next0, next));
            let qb = 0.5 * (vb0 * carried(vb0, here, side1) + vb1 * carried(vb1, next, nextside));
            let bb = a[ix(c - e - e)];
            let sl = select(side0.z, side0.y, first);
            let sr = select(side1.z, side1.y, first);
            let fl = a[ix(c - t - t)];
            let fr = a[ix(c + t + t)];
            let line = vec4<f32>(
                select(bb.z, bb.y, first), select(far.z, far.y, first),
                select(fl.z, fl.y, first), select(fr.z, fr.y, first)
            );
            let hm = max(0.5 * (here.x + next.x), 0.03);
            // Momentum kept as it's carried (Stelling & Duinmeijer 2003).
            let carry = (q1 * (upwind(q1, sn.x, s, sn.z, line.y) - s)
                - q0 * (upwind(q0, line.x, sn.x, s, sn.z) - s)
                + qb * (upwind(qb, sl, s, sr, line.w) - s)
                - qa * (upwind(qa, line.z, sl, s, sr) - s)) / (hm * dx);
            // Past a step down the depth alone pushes: a weir.
            let push = (max(z1, top) - max(z0, top)) / dx;
            s -= dt * (carry + G * push);
            let cross = 0.25 * (va0 + va1 + vb0 + vb1);
            let n = p.bed.x;
            s /= 1.0 + dt * G * n * n * length(vec2<f32>(s, cross)) / pow(hm, 1.3333);
            s = clamp(s, -most, most);
        }
        if (first) {
            out.y = s;
        } else {
            out.z = s;
        }
    }
    b[i] = out;
}

@compute @workgroup_size(8, 8)
fn depth(@builtin(global_invocation_id) id: vec3<u32>) {
    let c = vec2<i32>(id.xy);
    let i = ix(c);
    var s = a[i];
    if (s.w > CLIFF) {
        b[i] = vec4<f32>(0.0, s.yzw);
        return;
    }
    let west = a[ix(c - X)];
    let north = a[ix(c - Y)];
    if (s.y == 0.0 && s.z == 0.0 && west.y == 0.0 && north.z == 0.0) {
        b[i] = s;
        return;
    }
    let east = a[ix(c + X)];
    let south = a[ix(c + Y)];
    let w = select(west.y * carried(west.y, west, s), 0.0, c.x == 0);
    let n = select(north.z * carried(north.z, north, s), 0.0, c.y == 0);
    let out = s.y * carried(s.y, s, east) - w + s.z * carried(s.z, s, south) - n;
    s.x = max(s.x - p.step.y / p.step.x * out, 0.0);
    b[i] = s;
}

// --- Once a tick ----------------------------------------------------------

fn hash3(q: vec3<i32>) -> f32 {
    var h = bitcast<u32>(q.x) * 0x8da6b343u ^ bitcast<u32>(q.y) * 0xd8163841u
        ^ bitcast<u32>(q.z) * 0xcb1ab31fu;
    h = (h ^ (h >> 15u)) * 0x2c1b3c6du;
    h = (h ^ (h >> 12u)) * 0x297a2d39u;
    return f32((h ^ (h >> 15u)) & 0xffffffu) / 8388607.5 - 1.0;
}

// Smooth noise, -1 to 1.
fn noise3(q: vec3<f32>) -> f32 {
    let i = vec3<i32>(floor(q));
    let f = fract(q);
    let u = f * f * (3.0 - 2.0 * f);
    let o = vec2<i32>(0, 1);
    return mix(
        mix(mix(hash3(i + o.xxx), hash3(i + o.yxx), u.x), mix(hash3(i + o.xyx), hash3(i + o.yyx), u.x), u.y),
        mix(mix(hash3(i + o.xxy), hash3(i + o.yxy), u.x), mix(hash3(i + o.xyy), hash3(i + o.yyy), u.x), u.y),
        u.z
    );
}

// A push that only turns things round, of about 1 at most.
fn swirl(q: vec3<f32>) -> vec2<f32> {
    let n = noise3(q);
    let e = 0.25;
    return vec2<f32>(
        noise3(q + vec3<f32>(0.0, e, 0.0)) - n, n - noise3(q + vec3<f32>(e, 0.0, 0.0))
    ) / (e * 2.0);
}

// The speed in the middle of a cell.
fn mid(c: vec2<i32>) -> vec2<f32> {
    let s = a[ix(c)];
    return 0.5 * vec2<f32>(s.y + a[ix(c - X)].y, s.z + a[ix(c - Y)].z);
}

fn curl(c: vec2<i32>) -> f32 {
    return (mid(c + X).y - mid(c - X).y - mid(c + Y).x + mid(c - Y).x) * 0.5 / p.step.x;
}

fn foam_at(c: vec2<i32>) -> vec2<f32> {
    return was[ix(c)];
}

// Catmull-Rom through what was there: a plain blend every tick would
// smear foam to nothing in a second.
fn carried_foam(at: vec2<f32>) -> vec2<f32> {
    let q = at - 0.5;
    let i = vec2<i32>(floor(q));
    let f = q - floor(q);
    let w0 = f * (-0.5 + f * (1.0 - 0.5 * f));
    let w1 = 1.0 + f * f * (-2.5 + 1.5 * f);
    let w2 = f * (0.5 + f * (2.0 - 1.5 * f));
    let w3 = f * f * (-0.5 + 0.5 * f);
    let wx = vec4<f32>(w0.x, w1.x, w2.x, w3.x);
    let wy = vec4<f32>(w0.y, w1.y, w2.y, w3.y);
    var sum = vec2<f32>(0.0);
    var low = vec2<f32>(1e9);
    var high = vec2<f32>(-1e9);
    for (var y = 0; y < 4; y++) {
        for (var x = 0; x < 4; x++) {
            let v = foam_at(i + vec2<i32>(x - 1, y - 1));
            sum += v * (wx[x] * wy[y]);
            if (x > 0 && x < 3 && y > 0 && y < 3) {
                low = min(low, v);
                high = max(high, v);
            }
        }
    }
    // Bubbles spread, or eddies would roll foam up as fine as cream.
    let n = vec2<i32>(round(q));
    let spread = 0.25 * (foam_at(n + X) + foam_at(n - X) + foam_at(n + Y) + foam_at(n - Y));
    return mix(clamp(sum, low, high), spread, clamp(0.10 * (0.0625 / p.step.x), 0.0, 1.0));
}

fn coarse_ix(c: vec2<i32>) -> i32 {
    let k = clamp(c, vec2<i32>(0), vec2<i32>(p.shift.z - 1));
    return k.y * p.shift.z + k.x;
}

// The coarser grid's water at cell `c` of this one, over this one's `bed`:
// its surface between its wet cells, and its speeds at this one's faces.
fn from_coarse(c: vec2<i32>, bed: f32) -> vec3<f32> {
    let at = (vec2<f32>(p.origin.xy + c) + 0.5) * 0.5 - vec2<f32>(p.origin.zw);
    let q = at - 0.5;
    let i = vec2<i32>(floor(q));
    let f = q - floor(q);
    var level = 0.0;
    var sum = 0.0;
    var deepest = 0.0;
    for (var k = 0; k < 4; k++) {
        let o = vec2<i32>(k & 1, k >> 1u);
        let s = coarse[coarse_ix(i + o)];
        if (s.x > DRY && s.w < CLIFF) {
            let w = select(1.0 - f.x, f.x, o.x == 1) * select(1.0 - f.y, f.y, o.y == 1) + 1e-4;
            level += w * (s.x + s.w);
            sum += w;
            deepest = max(deepest, s.x);
        }
    }
    if (sum == 0.0) {
        return vec3<f32>(0.0);
    }
    let h = clamp(level / sum - bed, 0.0, deepest + 0.15);
    // Faces lie half a cell on.
    let qu = vec2<f32>(at.x + 0.25 - 1.0, q.y);
    let iu = vec2<i32>(floor(qu));
    let fu = qu - floor(qu);
    let u = mix(
        mix(coarse[coarse_ix(iu)].y, coarse[coarse_ix(iu + X)].y, fu.x),
        mix(coarse[coarse_ix(iu + Y)].y, coarse[coarse_ix(iu + X + Y)].y, fu.x), fu.y
    );
    let qv = vec2<f32>(q.x, at.y + 0.25 - 1.0);
    let iv = vec2<i32>(floor(qv));
    let fv = qv - floor(qv);
    let v = mix(
        mix(coarse[coarse_ix(iv)].z, coarse[coarse_ix(iv + X)].z, fv.x),
        mix(coarse[coarse_ix(iv + Y)].z, coarse[coarse_ix(iv + X + Y)].z, fv.x), fv.y
    );
    return vec3<f32>(h, u, v);
}

fn coarse_foam(c: vec2<i32>) -> vec2<f32> {
    let q = (vec2<f32>(p.origin.xy + c) + 0.5) * 0.5 - vec2<f32>(p.origin.zw) - 0.5;
    let i = vec2<i32>(floor(q));
    let f = q - floor(q);
    return mix(
        mix(coarse_was[coarse_ix(i)], coarse_was[coarse_ix(i + X)], f.x),
        mix(coarse_was[coarse_ix(i + Y)], coarse_was[coarse_ix(i + X + Y)], f.x), f.y
    );
}

// Cells from the edge over which a grid takes on the coarser one's water.
const RIM: f32 = 24.0;

fn in_lake(at: vec2<f32>) -> bool {
    return all(at > p.lake.xy) && all(at < p.lake.zw);
}

// What fell at `q`, in the foot's columns, this tick: m/s of water, its
// own m/s along x and z, and how hard it came down, all by area.
fn fell(q: vec2<f32>) -> vec4<f32> {
    let i = vec2<i32>(floor(q));
    let f = q - floor(q);
    var sum = vec4<f32>(0.0);
    for (var k = 0; k < 4; k++) {
        let o = vec2<i32>(k & 1, k >> 1u);
        let c = i + o;
        if (any(c < vec2<i32>(0)) || any(c >= foot.n.xy)) {
            continue;
        }
        let w = select(1.0 - f.x, f.x, o.x == 1) * select(1.0 - f.y, f.y, o.y == 1);
        let j = 4 * (c.y * foot.n.x + c.x);
        sum += w * vec4<f32>(f32(atomicLoad(&hits[j])), f32(atomicLoad(&hits[j + 1])), f32(atomicLoad(&hits[j + 2])), f32(atomicLoad(&hits[j + 3])));
    }
    return sum / (1048576.0 * foot.low.w * foot.low.w * p.step.z);
}

// The box's own water at `q`: surface, m/s, and foam.
fn boxed(q: vec2<f32>) -> vec4<f32> {
    let i = clamp(vec2<i32>(floor(q)), vec2<i32>(0), foot.n.xy - 2);
    let f = clamp(q - vec2<f32>(i), vec2<f32>(0.0), vec2<f32>(1.0));
    let k = foot.n.x * foot.n.y + i.y * foot.n.x + i.x;
    return mix(mix(ex[k], ex[k + 1], f.x), mix(ex[k + foot.n.x], ex[k + foot.n.x + 1], f.x), f.y);
}

// What falls into the lake and what the box at its foot holds, to cell
// `s`; its foam.
fn fallen_on(at: vec2<f32>, ground: f32, s: ptr<function, vec4<f32>>, had: vec2<f32>) -> vec2<f32> {
    var foam = had;
    let cell = foot.low.w;
    let q = (at - foot.low.xz) / cell;
    if (any(q < vec2<f32>(0.0)) || any(q > vec2<f32>(foot.n.xy - 1))) {
        return foam;
    }
    let tick = p.step.z;
    let h = (*s).x;
    if (h > DRY) {
        // It pushes what it lands on down and away.
        let here = fell(q);
        let e = max(p.step.x, cell);
        let slope = vec2<f32>(
            fell(q + vec2<f32>(e / cell, 0.0)).w - fell(q - vec2<f32>(e / cell, 0.0)).w,
            fell(q + vec2<f32>(0.0, e / cell)).w - fell(q - vec2<f32>(0.0, e / cell)).w
        ) / (2.0 * e);
        (*s).x += here.x * tick;
        let deep = max(h, 0.25);
        let push = (here.yz * 0.6 - here.x * (*s).yz) / deep - clamp(slope * 0.5, vec2<f32>(-30.0), vec2<f32>(30.0));
        (*s).y += push.x * tick;
        (*s).z += push.y * tick;
        let white = clamp(here.w * 0.9, 0.0, 1.0);
        foam = max(foam, vec2<f32>(min(foam.x + white * 0.35, 1.0), min(foam.y + white * 0.3, 1.1)) * step(0.01, white));
    }
    if (foot.n.w == 2) {
        let edge = min(min(q.x, q.y), min(f32(foot.n.x - 1) - q.x, f32(foot.n.y - 1) - q.y)) - 3.0;
        let w = smoothstep(4.0, 8.0, edge) * 0.6;
        let b = boxed(q);
        if (w > 0.0 && b.x > ground + 0.02 && ground < p.bed.y) {
            *s = vec4<f32>(mix((*s).xyz, vec3<f32>(b.x - ground, b.yz), w), (*s).w);
            foam = max(foam, vec2<f32>(smoothstep(0.1, 0.75, b.w), b.w) * smoothstep(3.0, 7.0, edge));
        }
    }
    return foam;
}

@compute @workgroup_size(8, 8)
fn react(@builtin(global_invocation_id) id: vec3<u32>) {
    let c = vec2<i32>(id.xy);
    let i = ix(c);
    var s = a[i];
    let at = place(c);
    let tick = p.step.z;
    let time = p.step.w;
    let ground = floor_of(s.w);
    var foam = vec2<f32>(0.0);
    let east = a[ix(c + X)];
    let south = a[ix(c + Y)];

    for (var k = 0; k < 4; k++) {
        let spring = p.springs[k];
        if (spring.w > 0.0 && distance(at, spring.xy) < spring.z) {
            s.x += tick * spring.w / (3.14159 * spring.z * spring.z);
        }
    }
    if (s.w > CLIFF) {
        b[i] = vec4<f32>(0.0, s.yzw);
        now[i] = vec2<f32>(0.0);
        return;
    }
    if (max(s.x, max(east.x, south.x)) > DRY) {
        let v = mid(c);
        let speed = length(v);
        let deep = max(s.x, 0.03);
        foam = carried_foam(vec2<f32>(c) + 0.5 - v * (tick / p.step.x));
        let squeezed = -(s.y - a[ix(c - X)].y + s.z - a[ix(c - Y)].z) / p.step.x;
        let w = curl(c);
        // Eddies the grid would smooth out are spun up again.
        let spin = vec2<f32>(
            abs(curl(c + X)) - abs(curl(c - X)), abs(curl(c + Y)) - abs(curl(c - Y))
        );
        let way = spin / max(length(spin), 1e-4);
        // Only where a shallow bed wears them down as fast: elsewhere
        // they'd feed themselves without end.
        let shallow = smoothstep(0.3, 1.0, speed) * (1.0 - smoothstep(0.5, 1.1, s.x));
        var force = vec2<f32>(way.y, -way.x)
            * (clamp(w, -8.0, 8.0) * p.step.x * 1.2 * p.bed.z * shallow);
        // The turbulence of a stony bed and of broken water, too small for
        // the grid: swirls of it that come and go, as strong as the flow
        // that makes them but never more than so much, or it would feed
        // on itself.
        let pace = min(speed, 1.8);
        let rough = p.bed.z * smoothstep(0.25, 0.7, speed)
            * min(pace * pace * (0.5 + 0.8 * min(foam.y, 1.0)) / (deep + 0.2), 4.5);
        if (rough > 0.01) {
            force += rough * (swirl(vec3<f32>(at * 1.5, time * 1.3))
                + 0.8 * swirl(vec3<f32>(at * 3.7 + 31.0, time * 2.9)));
        }
        force *= smoothstep(0.03, 0.12, s.x);
        let keep = vec2<f32>(select(0.0, 1.0, s.y != 0.0), select(0.0, 1.0, s.z != 0.0));
        s.y += clamp(force.x, -14.0, 14.0) * tick * keep.x;
        s.z += clamp(force.y, -14.0, 14.0) * tick * keep.y;

        // Where it's thrown together, as in a jump or against a stone, it
        // breaks and takes in air; so it does where it's steep.
        let z0 = s.x + ground;
        let steep = length(vec2<f32>(
            select(0.0, east.x + floor_of(east.w) - z0, east.x > 0.03 && east.w < CLIFF),
            select(0.0, south.x + floor_of(south.w) - z0, south.x > 0.03 && south.w < CLIFF)
        )) / p.step.x;
        let quick = smoothstep(0.5, 1.4, speed);
        let froude = speed / sqrt(G * deep);
        let breaks = min(max(squeezed - 1.5, 0.0) * 0.9, 3.0) * quick
            + min(max(steep - 0.34, 0.0) * 2.8, 2.0) * quick
            + smoothstep(1.3, 2.6, froude) * smoothstep(1.4, 2.8, speed) * 0.5;
        let wet = smoothstep(0.02, 0.08, s.x);
        // Where it's hard enough some of it flies up in drops.
        if (foot.n.w > 0 && p.step.x == FINEST && ground > p.bed.y + 0.3 && s.x > 0.04) {
            // Against what stands in it it's thrown together most.
            let strikes = smoothstep(0.9, 3.5, squeezed) * smoothstep(0.4, 1.2, speed)
                + 0.35 * smoothstep(0.5, 1.4, steep) * smoothstep(1.0, 2.2, speed);
            let draw = 0.5 + 0.5 * hash3(vec3<i32>(c + p.origin.xy, i32(time * 60.0 + 0.5)));
            if (draw < strikes * tick * 8.0) {
                let first = 9 * foot.n.x * foot.n.y;
                let k = atomicAdd(&hits[first], 1);
                if (k < STRIKES) {
                    let to = first + 1 + 6 * k;
                    atomicStore(&hits[to], bitcast<i32>(at.x));
                    atomicStore(&hits[to + 1], bitcast<i32>(z0 + 0.01));
                    atomicStore(&hits[to + 2], bitcast<i32>(at.y));
                    atomicStore(&hits[to + 3], bitcast<i32>(0.7 + min(speed, 2.6) * 0.75));
                    atomicStore(&hits[to + 4], bitcast<i32>(v.x));
                    atomicStore(&hits[to + 5], bitcast<i32>(v.y));
                }
            }
        }
        foam.x += tick * breaks * wet * (1.2 - foam.x);
        foam.y += tick * (breaks * 1.6 + 0.05 * abs(w)) * (1.2 - foam.y);
        // Thick foam lasts; thin foam pops.
        // On still water, off the stream's bed, it's a while going.
        let rests = select(1.0, 0.45, ground < p.bed.y - 0.3);
        foam.x *= exp(-tick * rests * mix(1.1, 0.36, smoothstep(0.1, 0.7, foam.x)));
        foam.y *= exp(-tick * 1.1);
    }
    for (var k = 0; k < 2; k++) {
        let f = p.falls[2 * k];
        let g = p.falls[2 * k + 1];
        if (g.x <= 0.0) {
            continue;
        }
        // It comes down in bunches, where it happens to, and is flung out
        // from there.
        let off = at - f.xy;
        let across = dot(off, vec2<f32>(-f.w, f.z));
        let along = dot(off, f.zw);
        let q = vec2<f32>(max(abs(across) - 0.38 * g.y, 0.0), along) / vec2<f32>(0.35, 0.4);
        let lands = exp(-dot(q, q));
        if (lands > 0.01 && s.x > DRY) {
            let beat = noise3(vec3<f32>(across * 2.6, along * 2.2, time * 3.4))
                + 0.6 * noise3(vec3<f32>(across * 6.0, along * 5.0 + 9.0, time * 8.0));
            let area = (0.76 * g.y + 0.62) * 0.71;
            s.x += tick * lands * (g.x / area * (1.0 + 1.1 * beat) + 2.4 * beat);
            let out = f.zw * (g.z * 0.7 * lands) + off * lands * 1.4;
            s.y += tick * (out.x * 2.5 + 3.5 * lands * noise3(vec3<f32>(at * 2.3, time * 3.0 + 40.0)));
            s.z += tick * (out.y * 2.5 + 3.5 * lands * noise3(vec3<f32>(at * 2.3 + 70.0, time * 3.0)));
            foam = max(foam, vec2<f32>(min(1.1 * lands, 1.0)));
        }
    }
    if (foot.n.w > 0) {
        foam = fallen_on(at, ground, &s, foam);
    }
    // What runs into the lake runs out of it again somewhere.
    if (ground < p.bed.y && in_lake(at)) {
        let rest = p.bed.y - ground;
        s.x += (rest - s.x) * tick * 0.06;
        let calm = exp(-tick * 0.05);
        s.y *= calm;
        s.z *= calm;
    }
    if (p.bed.w > 0.0) {
        let from_edge = vec2<f32>(min(c, vec2<i32>(p.shift.z - 1) - c));
        let w = 1.0 - clamp((min(from_edge.x, from_edge.y) - 3.0) / RIM, 0.0, 1.0);
        if (w > 0.0) {
            let round = from_coarse(c, ground);
            s = vec4<f32>(mix(s.xyz, round, w * w), s.w);
            foam = mix(foam, coarse_foam(c), w * w);
        }
    }
    b[i] = s;
    now[i] = foam;
}

// What the finer grid found goes back to the coarser one it lies in: `a`
// and `was` are the finer one's, `b` and `now` the coarser one's.
@compute @workgroup_size(8, 8)
fn give_back(@builtin(global_invocation_id) id: vec3<u32>) {
    let half = p.shift.z / 2;
    let c = vec2<i32>(id.xy);
    let rim = i32(RIM / 2.0) + 2;
    if (any(c < vec2<i32>(rim)) || any(c >= vec2<i32>(half - rim))) {
        return;
    }
    let to = coarse_ix(c + p.origin.xy / 2 - p.origin.zw);
    let f = c * 2;
    let q = array<vec4<f32>, 4>(a[ix(f)], a[ix(f + X)], a[ix(f + Y)], a[ix(f + X + Y)]);
    var was_there = b[to];
    if (was_there.w > CLIFF) {
        return;
    }
    was_there.x = 0.25 * (q[0].x + q[1].x + q[2].x + q[3].x);
    was_there.y = 0.5 * (q[1].y + q[3].y);
    was_there.z = 0.5 * (q[2].z + q[3].z);
    b[to] = was_there;
    now[to] = 0.25 * (was[ix(f)] + was[ix(f + X)] + was[ix(f + Y)] + was[ix(f + X + Y)]);
}

// --- When the window moves ------------------------------------------------

// The bed of cell `c`, as `gpu/rivers.rs` laid it out.
fn bed_at(c: vec2<i32>) -> f32 {
    let n = i32(p.world.w);
    let k = p.origin.xy + c - vec2<i32>(round(p.world.xy / p.step.x));
    if (any(k < vec2<i32>(0)) || any(k >= vec2<i32>(n))) {
        return 60.0;
    }
    return beds[p.shift.w + k.y * n + k.x];
}

// The settled water at cell `c`.
fn from_settled(c: vec2<i32>, bed: f32) -> vec3<f32> {
    let n = i32(p.world.z * 4.0);
    let k = vec2<i32>(floor((place(c) - p.world.xy) * 4.0));
    if (any(k < vec2<i32>(1)) || any(k >= vec2<i32>(n - 1))) {
        return vec3<f32>(0.0);
    }
    var near = settled[k.y * n + k.x];
    if (near.x <= DRY) {
        return vec3<f32>(0.0);
    }
    return vec3<f32>(clamp(near.x + floor_of(near.w) - floor_of(bed), 0.0, near.x + 0.15), near.yz);
}

@compute @workgroup_size(8, 8)
fn scroll(@builtin(global_invocation_id) id: vec3<u32>) {
    let c = vec2<i32>(id.xy);
    let from_cell = c + p.shift.xy;
    let i = ix(c);
    if (all(from_cell >= vec2<i32>(0)) && all(from_cell < vec2<i32>(p.shift.z))) {
        b[i] = a[ix(from_cell)];
        now[i] = was[ix(from_cell)];
        return;
    }
    let bed = bed_at(c);
    var s = vec3<f32>(0.0);
    var foam = vec2<f32>(0.0);
    if (bed < CLIFF) {
        if (p.bed.w > 0.0) {
            s = from_coarse(c, bed);
            foam = coarse_foam(c);
        } else {
            s = from_settled(c, bed);
        }
    }
    b[i] = vec4<f32>(s, bed);
    now[i] = foam;
}

// --- For the foot of a fall -----------------------------------------------

// Whether cell `q` of this grid is well inside it.
fn holds(q: vec2<f32>) -> bool {
    return all(q > vec2<f32>(3.0)) && all(q < vec2<f32>(f32(p.shift.z) - 4.0));
}

// What the lake has in each of the box's columns. The coarsest grid's
// first, and each finer one's over it.
@compute @workgroup_size(8, 8)
fn gather(@builtin(global_invocation_id) id: vec3<u32>) {
    let c = vec2<i32>(id.xy);
    if (any(c >= foot.n.xy)) {
        return;
    }
    let at = foot.low.xz + vec2<f32>(c) * foot.low.w;
    let q = at / p.step.x - vec2<f32>(p.origin.xy);
    if (!holds(q)) {
        return;
    }
    let i = vec2<i32>(floor(q - 0.5));
    let f = q - 0.5 - floor(q - 0.5);
    var sum = vec4<f32>(0.0);
    var wet = 0.0;
    var bed = 0.0;
    for (var k = 0; k < 4; k++) {
        let o = vec2<i32>(k & 1, k >> 1u);
        let s = a[ix(i + o)];
        let w = select(1.0 - f.x, f.x, o.x == 1) * select(1.0 - f.y, f.y, o.y == 1);
        bed += w * floor_of(s.w);
        if (s.x > DRY) {
            sum += w * vec4<f32>(s.x + floor_of(s.w), mid(i + o), 0.0);
            wet += w;
        }
    }
    let k = c.y * foot.n.x + c.x;
    if (wet > 0.0) {
        ex[k] = vec4<f32>(sum.xyz / wet, bed);
    } else {
        ex[k] = vec4<f32>(bed, 0.0, 0.0, bed);
    }
}

// How the stream comes to each lip.
@compute @workgroup_size(64)
fn gather_lips(@builtin(global_invocation_id) id: vec3<u32>) {
    let i = i32(id.x);
    if (i >= foot.n.z) {
        return;
    }
    let first = 2 * foot.n.x * foot.n.y;
    let lip = ex[first + i];
    let q = (lip.xy - lip.zw * (0.5 * p.step.x)) / p.step.x - vec2<f32>(p.origin.xy);
    if (!holds(q)) {
        return;
    }
    let c = vec2<i32>(floor(q));
    let s = a[ix(c)];
    var v = mid(c);
    // What crosses the face itself.
    if (abs(lip.z) > 0.5) {
        v.x = select(a[ix(c - X)].y, s.y, lip.z > 0.0);
    } else {
        v.y = select(a[ix(c - Y)].z, s.z, lip.w > 0.0);
    }
    ex[first + foot.n.z + i] = vec4<f32>(select(0.0, s.x, s.w < CLIFF), v, floor_of(s.w));
}
