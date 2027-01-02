// ---------------------------------------------------------------------------
// combustion_sim.wgsl — burning gas in a box (ADR-0130): low-Mach flow on a
// staggered grid. Each step moves the gas and its motion (MacCormack, held
// to what was there), burns fuel where it has heat and air, lets what that
// heats grow and rise, and finds the pressure that leaves no other growth.
// Then, once a tick, its own light: the sun's through it, and its glow's.
//
// Speeds are m/s, each on its cell's lower face; the gas is at the middles
// (combustion_look.wgsl says what it is). Prefixed with that file.
// ---------------------------------------------------------------------------

const MAX_SOURCES: i32 = 32;

struct Source {
    // Metres from the box's low corner, and its radius.
    from_: vec4<f32>,
    // The line's other end, and how flat it is.
    to: vec4<f32>,
    // m/s, and m/s outward.
    velocity: vec4<f32>,
    // 1,000 K over the air, fuel, smoke, and how uneven.
    gas: vec4<f32>,
};

struct Sim {
    // Cells, and the sources.
    n: vec4<i32>,
    // Metres a cell, seconds a step, seconds since it was lit, whether it
    // has a floor.
    step: vec4<f32>,
    // Cells the box has moved since the last step; w the step's number.
    shift: vec4<i32>,
    look: FireLook,
    // burn, heat (1,000 K), expansion, soot.
    burn: vec4<f32>,
    // burnout, smoke, clearing, sharpness.
    soot: vec4<f32>,
    // radiates, mixes, buoyancy, weight.
    cool: vec4<f32>,
    // swirl, turbulence, sparks' size, whether they're a burst.
    swirl: vec4<f32>,
    // The wind, m/s; w the over-relaxation of the pressure.
    wind: vec4<f32>,
    // The box's low corner in the world, and the light's gain.
    low: vec4<f32>,
    // Toward the sun; w 0 without one.
    sun: vec4<f32>,
    // Which light is its own, how many sparks, whether it stays put, and
    // `WALLS`, `FRESH` and `SETS_OFF`.
    own: vec4<i32>,
    // Sparks' speed and life; what share of its gas a step leaves.
    sparks: vec4<f32>,
    sources: array<Source, MAX_SOURCES>,
};

// Something in the box is solid.
const WALLS: i32 = 1;
// What the box holds is another fire's: this one starts from nothing.
const FRESH: i32 = 2;
// A burst of sparks begins.
const SETS_OFF: i32 = 4;

fn has(what: i32) -> bool {
    return (sim.own.w & what) != 0;
}

struct Spark {
    // Metres from the box's low corner, and 1,000 K.
    at: vec4<f32>,
    // m/s, and seconds it has left.
    going: vec4<f32>,
};

@group(0) @binding(0) var<uniform> sim: Sim;
@group(0) @binding(1) var clamped: sampler;
@group(0) @binding(2) var wrapped: sampler;
@group(0) @binding(3) var noise: texture_3d<f32>;
// x: 1 in a solid cell. y: which of its neighbours are, in 255ths: bit 0 to
// 5 for -x, +x, -y, +y, -z, +z (gpu/fire_solids.rs).
@group(0) @binding(4) var solid: texture_3d<f32>;

@group(0) @binding(10) var vel_a: texture_3d<f32>;
@group(0) @binding(11) var vel_b: texture_3d<f32>;
@group(0) @binding(12) var vel_t: texture_3d<f32>;
@group(0) @binding(13) var gas_a: texture_3d<f32>;
@group(0) @binding(14) var gas_b: texture_3d<f32>;
@group(0) @binding(15) var gas_t: texture_3d<f32>;
@group(0) @binding(16) var curl: texture_3d<f32>;
@group(0) @binding(17) var growth: texture_3d<f32>;
@group(0) @binding(18) var pressure: texture_3d<f32>;
@group(0) @binding(19) var coarse: texture_3d<f32>;
@group(0) @binding(20) var glow: texture_3d<f32>;

@group(0) @binding(30) var vel_a_out: texture_storage_3d<rgba16float, write>;
@group(0) @binding(31) var vel_b_out: texture_storage_3d<rgba16float, write>;
@group(0) @binding(32) var vel_t_out: texture_storage_3d<rgba16float, write>;
@group(0) @binding(33) var gas_a_out: texture_storage_3d<rgba16float, write>;
@group(0) @binding(34) var gas_b_out: texture_storage_3d<rgba16float, write>;
@group(0) @binding(35) var gas_t_out: texture_storage_3d<rgba16float, write>;
@group(0) @binding(36) var curl_out: texture_storage_3d<rgba16float, write>;
@group(0) @binding(37) var growth_out: texture_storage_3d<r32float, write>;
@group(0) @binding(38) var pressure_out: texture_storage_3d<r32float, read_write>;
@group(0) @binding(39) var coarse_out: texture_storage_3d<rgba16float, write>;
@group(0) @binding(40) var glow_out: texture_storage_3d<rgba16float, write>;
@group(0) @binding(41) var sunlit_out: texture_storage_3d<rgba16float, write>;
@group(0) @binding(42) var full_out: texture_storage_3d<r32float, write>;
@group(0) @binding(43) var noise_out: texture_storage_3d<rgba16float, write>;

@group(0) @binding(50) var<storage, read_write> sparks: array<Spark>;
// The scene's lights, four vec4s each.
@group(0) @binding(51) var<storage, read_write> scene_lights: array<vec4<f32>>;

fn size() -> vec3<f32> {
    return vec3<f32>(sim.n.xyz);
}

// The motion at `p`, in cells from the box's corner.
fn flow(p: vec3<f32>) -> vec3<f32> {
    let n = size();
    return vec3<f32>(
        textureSampleLevel(vel_a, clamped, (p + vec3<f32>(0.5, 0.0, 0.0)) / n, 0.0).x,
        textureSampleLevel(vel_a, clamped, (p + vec3<f32>(0.0, 0.5, 0.0)) / n, 0.0).y,
        textureSampleLevel(vel_a, clamped, (p + vec3<f32>(0.0, 0.0, 0.5)) / n, 0.0).z,
    );
}

// How far what's at `p` came in a step, in cells: by where it was halfway.
fn came(p: vec3<f32>) -> vec3<f32> {
    let k = sim.step.y / sim.step.x;
    let half_way = p - flow(p) * (0.5 * k);
    return flow(half_way) * k;
}

// Whether a place in cells is in the box, a floor being as good as more.
fn inside(p: vec3<f32>) -> f32 {
    let n = size();
    let low = vec3<f32>(0.0, select(0.0, -1e6, sim.step.w > 0.5), 0.0);
    return select(0.0, 1.0, all(p >= low) && all(p <= n));
}

// Its neighbours that are solid, and bit 6 for the cell itself.
fn walls_at(c: vec3<i32>) -> i32 {
    if (!has(WALLS)) {
        return 0;
    }
    let s = textureLoad(solid, clamp(c, vec3<i32>(0), sim.n.xyz - 1), 0).xy;
    return i32(s.y * 255.0 + 0.5) + select(0, 64, s.x > 0.5);
}

fn is_solid(c: vec3<i32>) -> bool {
    if (any(c < vec3<i32>(0)) || any(c >= sim.n.xyz)) {
        return false;
    }
    return textureLoad(solid, c, 0).x > 0.5;
}

// How much of what's looked up at `p` comes from cells that hold gas.
fn open_at(p: vec3<f32>) -> f32 {
    return 1.0 - textureSampleLevel(solid, clamped, p / size(), 0.0).x;
}

// No flow goes through a side of something solid.
fn hold(v: vec3<f32>, walls: i32) -> vec3<f32> {
    let shut = vec3<bool>((walls & 65) != 0, (walls & 68) != 0, (walls & 80) != 0);
    return select(v, vec3<f32>(0.0), shut);
}

// `way` from `p`, in cells, as far as the last place before anything solid.
fn until_solid(p: vec3<f32>, way: vec3<f32>) -> vec3<f32> {
    let count = clamp(ceil(length(way) * 1.5), 1.0, 60.0);
    for (var i = 1.0; i <= count; i += 1.0) {
        if (is_solid(vec3<i32>(floor(p + way * (i / count))))) {
            return way * ((i - 1.0) / count);
        }
    }
    return way;
}

const FACES = array<vec3<f32>, 3>(
    vec3<f32>(0.5, 0.0, 0.0), vec3<f32>(0.0, 0.5, 0.0), vec3<f32>(0.0, 0.0, 0.5),
);

// --- Moving it -----------------------------------------------------------------

@compute @workgroup_size(4, 4, 4)
fn advect(@builtin(global_invocation_id) id: vec3<u32>) {
    let c = vec3<i32>(id);
    if (any(c >= sim.n.xyz)) {
        return;
    }
    if (has(FRESH)) {
        textureStore(vel_t_out, c, vec4<f32>(0.0));
        textureStore(gas_t_out, c, vec4<f32>(0.0));
        return;
    }
    let n = size();
    let p = vec3<f32>(c + sim.shift.xyz) + 0.5;
    var v = vec3<f32>(0.0);
    for (var a = 0; a < 3; a++) {
        let from_ = p - FACES[a];
        // What comes in from outside goes as the wind does, or a draft would
        // feed itself.
        let at = from_ - came(from_);
        v[a] = mix(sim.wind[a], flow(at)[a], inside(at));
    }
    var way = came(p);
    var open = 1.0;
    if (has(WALLS)) {
        let here = vec3<f32>(c) + 0.5;
        way = -until_solid(here, -way);
        open = select(open_at(here - way), 0.0, is_solid(c));
    }
    let from_ = p - way;
    // What's solid holds no gas, and thins none beside it.
    let gas = textureSampleLevel(gas_a, clamped, from_ / n, 0.0)
        * (inside(from_) * select(0.0, 1.0 / max(open, 0.1), open > 0.02));
    textureStore(vel_t_out, c, vec4<f32>(v, 0.0));
    textureStore(gas_t_out, c, gas);
}

fn load_vel(c: vec3<i32>) -> vec3<f32> {
    return textureLoad(vel_a, clamp(c, vec3<i32>(0), sim.n.xyz - 1), 0).xyz;
}

fn load_gas(c: vec3<i32>) -> vec4<f32> {
    return textureLoad(gas_a, clamp(c, vec3<i32>(0), sim.n.xyz - 1), 0);
}

// What moving it there and back again shows was lost, put back, but never
// past what was round where it came from.
@compute @workgroup_size(4, 4, 4)
fn correct(@builtin(global_invocation_id) id: vec3<u32>) {
    let c = vec3<i32>(id);
    if (any(c >= sim.n.xyz)) {
        return;
    }
    if (has(FRESH)) {
        textureStore(vel_b_out, c, vec4<f32>(0.0));
        textureStore(gas_b_out, c, vec4<f32>(0.0));
        return;
    }
    let n = size();
    let old = c + sim.shift.xyz;
    let p = vec3<f32>(old) + 0.5;
    let here = vec3<f32>(c) + 0.5;
    let sharp = 0.5 * sim.soot.w;

    var v = textureLoad(vel_t, c, 0).xyz;
    for (var a = 0; a < 3; a++) {
        let way = came(p - FACES[a]);
        if (inside(p - FACES[a] - way) < 0.5) {
            continue;
        }
        let back = textureSampleLevel(vel_t, clamped, (here + way) / n, 0.0)[a];
        let fixed = v[a] + sharp * (load_vel(old)[a] - back);
        let corner = vec3<i32>(floor(p - way - 0.5));
        var low = 1e9;
        var high = -1e9;
        for (var k = 0; k < 8; k++) {
            let s = load_vel(corner + vec3<i32>(k & 1, (k >> 1u) & 1, k >> 2u))[a];
            low = min(low, s);
            high = max(high, s);
        }
        v[a] = clamp(fixed, low, high);
    }

    let way = came(p);
    var gas = textureLoad(gas_t, c, 0);
    // Beside something solid there's less to go by, and it's left as it is.
    let clear = !has(WALLS) || (open_at(here - way) > 0.999 && open_at(here + way) > 0.999
        && dot(until_solid(here, -way) + way, way) < 1e-6);
    if (inside(p - way) > 0.5 && clear) {
        let back = textureSampleLevel(gas_t, clamped, (here + way) / n, 0.0);
        let fixed = gas + sharp * (load_gas(old) - back);
        let corner = vec3<i32>(floor(p - way - 0.5));
        var low = vec4<f32>(1e9);
        var high = vec4<f32>(-1e9);
        for (var k = 0; k < 8; k++) {
            let s = load_gas(corner + vec3<i32>(k & 1, (k >> 1u) & 1, k >> 2u));
            low = min(low, s);
            high = max(high, s);
        }
        gas = clamp(fixed, low, high);
    }
    textureStore(vel_b_out, c, vec4<f32>(v, 0.0));
    textureStore(gas_b_out, c, gas);
}

// --- Burning it ------------------------------------------------------------------

fn vel_at(c: vec3<i32>) -> vec3<f32> {
    return textureLoad(vel_b, clamp(c, vec3<i32>(0), sim.n.xyz - 1), 0).xyz;
}

fn gas_at(c: vec3<i32>) -> vec4<f32> {
    return textureLoad(gas_b, clamp(c, vec3<i32>(0), sim.n.xyz - 1), 0);
}

const X = vec3<i32>(1, 0, 0);
const Y = vec3<i32>(0, 1, 0);
const Z = vec3<i32>(0, 0, 1);

// The swirl at a cell's middle, 1/s, and how much there is.
@compute @workgroup_size(4, 4, 4)
fn swirl(@builtin(global_invocation_id) id: vec3<u32>) {
    let c = vec3<i32>(id);
    if (any(c >= sim.n.xyz)) {
        return;
    }
    let x = vel_at(c + X) - vel_at(c - X);
    let y = vel_at(c + Y) - vel_at(c - Y);
    let z = vel_at(c + Z) - vel_at(c - Z);
    let w = vec3<f32>(y.z - z.y, z.x - x.z, x.y - y.x) * (0.5 / sim.step.x);
    textureStore(curl_out, c, vec4<f32>(w, length(w)));
}

fn curl_at(c: vec3<i32>) -> f32 {
    return textureLoad(curl, clamp(c, vec3<i32>(0), sim.n.xyz - 1), 0).w;
}

// How much of a source is at `p`, metres from the low corner. A jet's is
// all the way what it lets out gets in a step, widening as a jet does: it
// may cross dozens of cells in one, and would be a row of dots.
fn source_at(s: Source, p: vec3<f32>) -> f32 {
    let sweep = s.velocity.xyz * sim.step.y;
    let along = s.to.xyz + sweep - s.from_.xyz;
    let t = clamp(dot(p - s.from_.xyz, along) / max(dot(along, along), 1e-9), 0.0, 1.0);
    var off = p - (s.from_.xyz + along * t);
    off.y /= s.to.w;
    let wide = s.from_.w + 0.2 * length(sweep) * t;
    let edge = max(0.5 * sim.step.x, 0.15 * wide);
    return 1.0 - smoothstep(wide - edge, wide + edge, length(off));
}

// Whether nothing solid is between a place in a source and one it reaches.
// What holds the source itself doesn't count.
fn reaches(s: Source, p: vec3<f32>) -> bool {
    let along = s.to.xyz - s.from_.xyz;
    let t = clamp(dot(p - s.from_.xyz, along) / max(dot(along, along), 1e-9), 0.0, 1.0);
    let from_ = (s.from_.xyz + along * t) / sim.step.x;
    let way = p / sim.step.x - from_;
    let count = clamp(ceil(length(way) * 1.5), 1.0, 90.0);
    var out = false;
    for (var i = 0.0; i < count; i += 1.0) {
        let shut = is_solid(vec3<i32>(floor(from_ + way * (i / count))));
        if (shut && out) {
            return false;
        }
        out = out || !shut;
    }
    return true;
}

@compute @workgroup_size(4, 4, 4)
fn burn(@builtin(global_invocation_id) id: vec3<u32>) {
    let c = vec3<i32>(id);
    if (any(c >= sim.n.xyz)) {
        return;
    }
    let dx = sim.step.x;
    let dt = sim.step.y;
    let walls = walls_at(c);
    if ((walls & 64) != 0) {
        textureStore(vel_t_out, c, vec4<f32>(0.0));
        textureStore(gas_a_out, c, vec4<f32>(0.0));
        return;
    }
    var v = vel_at(c);
    var gas = gas_at(c);

    // Hot gas is thick: what keeps a candle's flame smooth and lets a
    // campfire's tear, at their own sizes.
    let thick = 1.5e-5 * pow((gas.x + AIR) / AIR, 1.7);
    let spread = min(thick * dt / (dx * dx), 0.15);
    if (spread > 1e-4) {
        var around = gas_at(c + X) + gas_at(c - X) + gas_at(c + Y) + gas_at(c - Y)
            + gas_at(c + Z) + gas_at(c - Z) - 6.0 * gas;
        // Nothing goes into what's solid.
        around += gas * f32(countOneBits(walls));
        gas += spread * around;
        v += spread * (vel_at(c + X) + vel_at(c - X) + vel_at(c + Y) + vel_at(c - Y)
            + vel_at(c + Z) + vel_at(c - Z) - 6.0 * v);
    }

    // What comes in.
    let p = (vec3<f32>(c) + 0.5) * dx;
    for (var i = 0; i < sim.n.w; i++) {
        let s = sim.sources[i];
        var much = source_at(s, p);
        if (much <= 0.0 || (has(WALLS) && !reaches(s, p))) {
            continue;
        }
        var kick = 1.0;
        if (s.gas.w > 0.0) {
            let wide = s.from_.w * 3.2;
            let at = p / wide + vec3<f32>(0.13, -0.9, 0.07) * (sim.step.z * 1.7) + f32(i) * 0.37;
            let rough = textureSampleLevel(noise, wrapped, at, 0.0).w
                + 0.5 * textureSampleLevel(noise, wrapped, at * 2.3 + 0.4, 0.0).w;
            much *= mix(1.0, smoothstep(-0.35, 0.35, rough), s.gas.w);
            kick = 1.0 + 1.4 * s.gas.w * rough;
        }
        gas = vec4<f32>(
            max(gas.x, s.gas.x * much),
            max(gas.y, s.gas.y * much),
            max(gas.z, s.gas.z * much),
            gas.w,
        );
        let middle = 0.5 * (s.from_.xyz + s.to.xyz);
        let out = (p - middle) / max(length(p - middle), 0.25 * s.from_.w);
        let goes = s.velocity.xyz * kick + out * (s.velocity.w * kick);
        if (dot(goes, goes) > 0.0) {
            v = mix(v, goes, much);
        }
    }

    // Fuel into heat and soot, soot into smoke.
    let catches = fire_catches(gas, sim.look.burns.x, sim.look.burns.y);
    let burnt = gas.y * (1.0 - exp(-sim.burn.x * catches * dt));
    gas.y -= burnt;
    // A part of fuel heats several of air, but never past what the flame
    // could be.
    let parts_ = mix(5.0, 1.0, sim.look.burns.y);
    let heated = min(burnt * parts_ * sim.burn.y, max(sim.burn.y - gas.x, 0.0));
    gas.x += heated;
    // Fuel that has to find its air makes no soot until it's hot: what
    // leaves a flame's foot blue.
    let sooty = mix(smoothstep(1.15, 1.62, gas.x), 1.0, min(4.0 * sim.look.burns.y, 1.0));
    gas.w += burnt * sim.burn.w * sooty;
    var grows = heated / (gas.x + AIR);

    let out = gas.w * (1.0 - exp(-sim.soot.x * dt));
    gas.w -= out;
    gas.z = (gas.z + out * sim.soot.y) * exp(-sim.soot.z * dt);

    // Radiating by T⁴ is what makes a white core yellow at once and an
    // orange one last; soot is what radiates.
    let before = gas.x;
    let soot = clamp(0.15 + gas.w + gas.z, 0.0, 1.5);
    let t = max(gas.x, 1e-3);
    gas.x = pow(1.0 / (t * t * t) + 3.0 * sim.cool.x * soot * dt, -1.0 / 3.0);
    gas.x *= exp(-sim.cool.y * dt);
    grows -= 0.5 * (before - gas.x) / (before + AIR);

    // What swells is thinner.
    gas = vec4<f32>(gas.x, gas.yzw / (1.0 + max(grows, 0.0) * sim.burn.z));

    // Hot gas is light, and rises.
    let over = 0.5 * (gas.x + gas_at(c - Y).x) / AIR;
    v.y += dt * 9.81 * (sim.cool.z * over / (1.0 + 0.3 * over) - sim.cool.w * gas.z);

    let speed = length(v);
    // What the grid rubs out of the swirl.
    if (sim.swirl.x > 0.0) {
        let slope = vec3<f32>(
            curl_at(c + X) - curl_at(c - X),
            curl_at(c + Y) - curl_at(c - Y),
            curl_at(c + Z) - curl_at(c - Z),
        );
        let w = textureLoad(curl, c, 0);
        let push = cross(slope / max(length(slope), 1e-4), w.xyz);
        v += push * (sim.swirl.x * dx * dt * 4.0) * smoothstep(0.02, 0.3, gas.x + gas.z);
    }
    // And swirls smaller than it has: a field that has no ends, so it
    // adds no growth, turned over as fast as what it's on goes.
    if (sim.swirl.y > 0.0) {
        let hold = min(dt * speed / (5.0 * dx), 0.5);
        let at = vec3<f32>(c + sim.shift.xyz) / 64.0;
        let t = sim.step.z * 0.31;
        let fine = textureSampleLevel(noise, wrapped, at * 1.3 + vec3<f32>(t, -t, 0.5 * t), 0.0).xyz
            + 0.6 * textureSampleLevel(noise, wrapped, at * 2.9 + vec3<f32>(-t, 0.3, t), 0.0).xyz;
        v += fine * (sim.swirl.y * speed * hold * smoothstep(0.03, 0.4, gas.x + 0.5 * gas.z));
    }

    // Both turn it and never speed it up, or they'd feed themselves.
    v *= min(1.0, speed / max(length(v), 1e-6));

    // Toward its open sides the air is what's outside, and the gas ends
    // before they do.
    let n = size();
    let q = vec3<f32>(c) + 0.5;
    let side = min(min(q.x, n.x - q.x), min(q.z, n.z - q.z));
    let open = min(side, n.y - q.y);
    gas *= smoothstep(0.5, 4.5, open);
    v.x = mix(sim.wind.x, v.x, smoothstep(0.0, 4.0, side));
    v.z = mix(sim.wind.z, v.z, smoothstep(0.0, 4.0, side));
    v.y *= smoothstep(-1.0, 3.0, side);
    // Nothing is drawn in through its ends, only its sides.
    if (v.y < 0.0) {
        v.y *= smoothstep(0.0, 6.0, n.y - q.y);
    } else if (sim.step.w < 0.5) {
        v.y *= smoothstep(0.0, 6.0, q.y);
    }
    // Nothing goes farther in a step than can be followed.
    let most = 40.0 * dx / dt;
    v *= min(1.0, most / max(length(v), 1e-6));
    if (sim.step.w > 0.5 && c.y == 0) {
        v.y = 0.0;
    }
    textureStore(vel_t_out, c, vec4<f32>(hold(v, walls), grows * sim.burn.z / dt));
    textureStore(gas_a_out, c, max(gas * sim.sparks.z, vec4<f32>(0.0)));
}

// --- The pressure -----------------------------------------------------------------

// Whether the pressure is found at a cell: all but the outermost at the
// open sides, where it's the air's.
fn held(c: vec3<i32>) -> bool {
    let low = vec3<i32>(1, select(1, 0, sim.step.w > 0.5), 1);
    return all(c >= low) && all(c < sim.n.xyz - 1);
}

@compute @workgroup_size(4, 4, 4)
fn diverge(@builtin(global_invocation_id) id: vec3<u32>) {
    let c = vec3<i32>(id);
    if (any(c >= sim.n.xyz)) {
        return;
    }
    var d = 0.0;
    if (held(c) && (walls_at(c) & 64) == 0) {
        let v = textureLoad(vel_t, c, 0);
        d = textureLoad(vel_t, c + X, 0).x + textureLoad(vel_t, c + Y, 0).y
            + textureLoad(vel_t, c + Z, 0).z - v.x - v.y - v.z - v.w * sim.step.x;
    }
    textureStore(growth_out, c, vec4<f32>(d, 0.0, 0.0, 0.0));
}

// One color of a checkerboard at a time, each from the other's latest.
fn relax(id: vec3<u32>, color: i32) {
    var c = vec3<i32>(id);
    c.x = 2 * c.x + ((c.y + c.z + color) & 1);
    if (!held(c)) {
        return;
    }
    var around = 0.0;
    var sides = 5.0;
    let walls = walls_at(c);
    if (walls == 0) {
        around = textureLoad(pressure_out, c + X).r + textureLoad(pressure_out, c - X).r
            + textureLoad(pressure_out, c + Y).r
            + textureLoad(pressure_out, c + Z).r + textureLoad(pressure_out, c - Z).r;
        if (c.y > 0) {
            around += textureLoad(pressure_out, c - Y).r;
            sides = 6.0;
        }
    } else {
        if ((walls & 64) != 0) {
            return;
        }
        sides = 0.0;
        for (var i = 0; i < 6; i++) {
            var b = c;
            b[i >> 1u] += 2 * (i & 1) - 1;
            if (((walls >> u32(i)) & 1) == 0 && b.y >= 0) {
                around += textureLoad(pressure_out, b).r;
                sides += 1.0;
            }
        }
        if (sides == 0.0) {
            return;
        }
    }
    let found = (around - textureLoad(growth, c, 0).r) / sides;
    let old = textureLoad(pressure_out, c).r;
    textureStore(pressure_out, c, vec4<f32>(mix(old, found, sim.wind.w), 0.0, 0.0, 0.0));
}

// No pressure, for a fire that starts from nothing.
@compute @workgroup_size(4, 4, 4)
fn rest(@builtin(global_invocation_id) id: vec3<u32>) {
    textureStore(pressure_out, vec3<i32>(id), vec4<f32>(0.0));
}

@compute @workgroup_size(4, 4, 4)
fn relax_red(@builtin(global_invocation_id) id: vec3<u32>) {
    relax(id, 0);
}

@compute @workgroup_size(4, 4, 4)
fn relax_black(@builtin(global_invocation_id) id: vec3<u32>) {
    relax(id, 1);
}

@compute @workgroup_size(4, 4, 4)
fn project(@builtin(global_invocation_id) id: vec3<u32>) {
    let c = vec3<i32>(id);
    if (any(c >= sim.n.xyz)) {
        return;
    }
    let here = textureLoad(pressure, c, 0).r;
    let v = textureLoad(vel_t, c, 0);
    var slope = vec3<f32>(0.0);
    for (var a = 0; a < 3; a++) {
        if (c[a] > 0) {
            var b = c;
            b[a] -= 1;
            slope[a] = here - textureLoad(pressure, b, 0).r;
        }
    }
    textureStore(vel_a_out, c, vec4<f32>(hold(v.xyz - slope, walls_at(c)), 0.0));
}

// --- Its light ----------------------------------------------------------------------

// Four cells a side: what they give off and hide on the whole, and whether
// there's anything in them or beside them at all.
@compute @workgroup_size(4, 4, 4)
fn gather(@builtin(global_invocation_id) id: vec3<u32>) {
    let c = vec3<i32>(id);
    if (any(c * 4 >= sim.n.xyz)) {
        return;
    }
    var sum = vec4<f32>(0.0);
    var most = 0.0;
    for (var z = -1; z < 5; z++) {
        for (var y = -1; y < 5; y++) {
            for (var x = -1; x < 5; x++) {
                let q = vec3<i32>(x, y, z);
                let gas = load_gas(c * 4 + q);
                let hides = fire_hides(gas, sim.look);
                most = max(most, hides + gas.y * sim.look.burns.z);
                if (all(q >= vec3<i32>(0)) && all(q < vec3<i32>(4))) {
                    sum += vec4<f32>(fire_glows(gas, sim.look), hides);
                }
            }
        }
    }
    textureStore(coarse_out, c, min(sum / 64.0, vec4<f32>(6e4)));
    textureStore(full_out, c, vec4<f32>(most, 0.0, 0.0, 0.0));
}

// How much of the sun gets to every other cell.
@compute @workgroup_size(4, 4, 4)
fn sunlight(@builtin(global_invocation_id) id: vec3<u32>) {
    let c = vec3<i32>(id);
    if (any(c * 2 >= sim.n.xyz)) {
        return;
    }
    var through = 1.0;
    if (sim.sun.w > 0.5) {
        let n = size();
        var p = vec3<f32>(c * 2) + 1.0;
        var deep = 0.0;
        var step = 1.5;
        p += sim.sun.xyz * 1.0;
        for (var i = 0; i < 28; i++) {
            p += sim.sun.xyz * step * 0.5;
            if (any(p < vec3<f32>(0.0)) || any(p > n)) {
                break;
            }
            let gas = textureSampleLevel(gas_a, clamped, p / n, 0.0);
            deep += fire_hides(gas, sim.look) * step;
            p += sim.sun.xyz * step * 0.5;
            step *= 1.07;
        }
        // Light scattered on and on reaches deeper than what comes
        // straight: two slopes for one.
        let d = deep * sim.step.x;
        through = 0.75 * exp(-d) + 0.25 * exp(-0.25 * d);
    }
    textureStore(sunlit_out, c, vec4<f32>(through, 0.0, 0.0, 0.0));
}

const WAYS: i32 = 32;

// What of its own glow comes to each four cells from all round, and how
// much of the sky.
@compute @workgroup_size(4, 4, 4)
fn light(@builtin(global_invocation_id) id: vec3<u32>) {
    let c = vec3<i32>(id);
    let n = (size() / 4.0);
    if (any(c * 4 >= sim.n.xyz)) {
        return;
    }
    let from_ = vec3<f32>(c) + 0.5;
    var sum = vec3<f32>(0.0);
    var sky = 0.0;
    var skies = 0.0;
    let cell = sim.step.x * 4.0;
    for (var w = 0; w < WAYS; w++) {
        let y = 1.0 - 2.0 * (f32(w) + 0.5) / f32(WAYS);
        let a = f32(w) * 2.39996;
        let r = sqrt(1.0 - y * y);
        let way = vec3<f32>(r * cos(a), y, r * sin(a));
        var through = 1.0;
        var at = 0.3;
        var step = 0.8;
        for (var i = 0; i < 14; i++) {
            let p = from_ + way * (at + 0.5 * step);
            if (any(p < vec3<f32>(0.0)) || any(p > n)) {
                break;
            }
            let s = textureSampleLevel(coarse, clamped, p / n, 0.0);
            let part = exp(-s.a * step * cell);
            sum += s.rgb * (through * step * cell * 0.5 * (1.0 + part));
            through *= part;
            at += step;
            step *= 1.13;
        }
        // A sky is brighter than the ground.
        let weight = 0.35 + 0.65 * max(y, 0.0);
        sky += through * weight;
        skies += weight;
    }
    textureStore(glow_out, c, vec4<f32>(min(sum / f32(WAYS), vec3<f32>(6e4)), sky / skies));
}

var<workgroup> parts: array<vec4<f32>, 256>;
var<workgroup> places: array<vec4<f32>, 256>;

// The light it casts on the scene: all it gives off that gets out.
@compute @workgroup_size(256)
fn shine(@builtin(local_invocation_index) id: u32) {
    let n = sim.n.xyz / 4;
    let all_ = n.x * n.y * n.z;
    var sum = vec3<f32>(0.0);
    var place = vec4<f32>(0.0);
    for (var i = i32(id); i < all_; i += 256) {
        let c = vec3<i32>(i % n.x, (i / n.x) % n.y, i / (n.x * n.y));
        let gives = textureLoad(coarse, c, 0).rgb * textureLoad(glow, c, 0).a;
        let much = dot(gives, vec3<f32>(0.2126, 0.7152, 0.0722));
        sum += gives;
        place += vec4<f32>((vec3<f32>(c) + 0.5) * much, much);
    }
    parts[id] = vec4<f32>(sum, 0.0);
    places[id] = place;
    workgroupBarrier();
    if (id != 0u) {
        return;
    }
    sum = vec3<f32>(0.0);
    place = vec4<f32>(0.0);
    for (var i = 0; i < 256; i++) {
        sum += parts[i].rgb;
        place += places[i];
    }
    let cell = sim.step.x * 4.0;
    let at = u32(sim.own.x) * 4u;
    // Radiant intensity: what's given off, over all of it.
    scene_lights[at + 1u] = vec4<f32>(sum * (cell * cell * cell * sim.low.w), 1.0);
    if (sim.own.z == 0 && place.w > 1e-6) {
        let middle = place.xyz / place.w * cell + sim.low.xyz;
        scene_lights[at] = vec4<f32>(middle, scene_lights[at].w);
    }
}

// --- Sparks ---------------------------------------------------------------------------

fn random(a: u32) -> f32 {
    var h = a * 0x8da6b343u + 0x9e3779b9u;
    h = (h ^ (h >> 15u)) * 0x2c1b3c6du;
    h = (h ^ (h >> 12u)) * 0x297a2d39u;
    return f32((h ^ (h >> 15u)) & 0xffffffu) / 16777216.0;
}

@compute @workgroup_size(64)
fn spark(@builtin(global_invocation_id) id: vec3<u32>) {
    let i = id.x;
    if (i >= u32(sim.own.y)) {
        return;
    }
    let dt = sim.step.y;
    let dx = sim.step.x;
    var s = sparks[i];
    s.going.w -= dt;
    let burst = sim.swirl.w > 0.5;
    if (has(FRESH)) {
        s.going.w = 0.0;
    }
    let seed = i * 8u + u32(sim.shift.w) * 65537u;
    // One that's over sets off again, unless they all go at once; then half
    // of those still in the air are left to the burst before.
    let over = s.going.w <= 0.0;
    let again = select(
        over && random(seed + 7u) < dt / sim.sparks.y * 3.0 && !has(FRESH),
        has(SETS_OFF) && (over || random(seed + 7u) < 0.5),
        burst,
    );
    if (again && sim.n.w > 0) {
        let from_ = sim.sources[0];
        let y = select(1.0 - 2.0 * random(seed), 0.35 + 0.65 * random(seed), !burst);
        let a = 6.2831853 * random(seed + 1u);
        let r = sqrt(max(1.0 - y * y, 0.0));
        let way = vec3<f32>(r * cos(a), y, r * sin(a));
        let out = sqrt(random(seed + 2u));
        s.at = vec4<f32>(
            mix(from_.from_.xyz, from_.to.xyz, random(seed + 3u))
                + vec3<f32>(way.x, 0.3 * way.y, way.z) * (from_.from_.w * out),
            1.5 + 0.7 * random(seed + 4u),
        );
        let fast = 0.25 + 0.75 * random(seed + 5u);
        s.going = vec4<f32>(way * (sim.sparks.x * fast), sim.sparks.y * (0.25 + 0.75 * random(seed + 6u)));
    }
    if (s.going.w > 0.0) {
        let gas = flow(s.at.xyz / dx);
        // The lighter it is the more the air has it.
        let drag = 1.0 + 3.0 * random(i * 8u + 5u);
        var v = s.going.xyz + (gas - s.going.xyz) * (1.0 - exp(-drag * dt));
        v.y -= 3.5 * dt;
        var at = s.at.xyz + v * dt;
        if (sim.step.w > 0.5 && at.y < 0.0) {
            at.y = -at.y;
            v = v * vec3<f32>(0.5, -0.3, 0.5);
        }
        if (has(WALLS) && is_solid(vec3<i32>(floor(at / dx)))) {
            at = s.at.xyz;
            v *= -0.3;
        }
        s = Spark(vec4<f32>(at, s.at.w - dt * 0.55 / sim.sparks.y * s.at.w), vec4<f32>(v, s.going.w));
    }
    sparks[i] = s;
}

// --- Noise ----------------------------------------------------------------------------

// A smooth value at each of 16 places a side, over and over.
fn lattice(c: vec3<i32>, k: i32, seed: u32) -> f32 {
    let q = vec3<u32>(((c % k) + k) % k);
    return random(q.x + 64u * q.y + 4096u * q.z + seed * 262144u) * 2.0 - 1.0;
}

fn smooth_noise(p: vec3<f32>, k: i32, seed: u32) -> f32 {
    let c = vec3<i32>(floor(p));
    let f = fract(p);
    let w = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
    var v = 0.0;
    for (var i = 0; i < 8; i++) {
        let q = vec3<i32>(i & 1, (i >> 1u) & 1, i >> 2u);
        let s = select(1.0 - w, w, q == vec3<i32>(1));
        v += lattice(c + q, k, seed) * s.x * s.y * s.z;
    }
    return v;
}

// xyz: a swirling field without ends. w: bumps of three sizes.
@compute @workgroup_size(4, 4, 4)
fn make_noise(@builtin(global_invocation_id) id: vec3<u32>) {
    let p = (vec3<f32>(id) + 0.5) / 64.0;
    let k = 12.0;
    let e = 0.05;
    var d: array<vec3<f32>, 3>;
    for (var a = 0; a < 3; a++) {
        var o = vec3<f32>(0.0);
        o[a] = e;
        for (var s = 0u; s < 3u; s++) {
            d[a][s] = (smooth_noise(p * k + o, 12, s) - smooth_noise(p * k - o, 12, s)) / (2.0 * e);
        }
    }
    let w = vec3<f32>(d[1].z - d[2].y, d[2].x - d[0].z, d[0].y - d[1].x);
    let bumps = smooth_noise(p * 4.0, 4, 3u) * 0.6 + smooth_noise(p * 8.0, 8, 4u) * 0.35
        + smooth_noise(p * 16.0, 16, 5u) * 0.2;
    textureStore(noise_out, vec3<i32>(id), vec4<f32>(w * 0.6, bumps));
}
