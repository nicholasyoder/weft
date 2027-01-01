// ---------------------------------------------------------------------------
// river.wgsl — live water's surface (ADR-0116): the nested grids of
// river_sim.wgsl, and the lake's waves where they're the lake, as one
// surface. Appended to water.wgsl, whose `from_above` shades it. Everything
// is found from where a point is, never from which grid's mesh it's on, so
// two meshes that overlap look the same.
// ---------------------------------------------------------------------------

struct River {
    // Each grid's: low x and z, metres a cell, cells on a side; 0 for none.
    grids: array<vec4<f32>, 5>,
    // x: seconds. y: the lake's level. z: how many grids. w: 1 if the eye
    // may be under it.
    info: vec4<f32>,
    // Low x, z, high x, z.
    lake: vec4<f32>,
};

@group(0) @binding(6) var<uniform> river: River;
@group(0) @binding(7) var river_heights: texture_2d_array<f32>;
// The slope along x and z, foam, and how churned up it is.
@group(0) @binding(8) var river_looks: texture_2d_array<f32>;
// m/s along x and z, depth, and 1 where it's wet, 0.5 just past that.
@group(0) @binding(9) var river_flows: texture_2d_array<f32>;
@group(0) @binding(10) var<storage, read> river_tiles: array<u32>;

// How much of grid `k` shows at `p`: none at its rim, which the mesh of
// the one round it covers too.
fn grid_share(p: vec2<f32>, k: i32) -> f32 {
    let g = river.grids[k];
    if (g.w == 0.0) {
        return 0.0;
    }
    let q = (p - g.xy) / g.z;
    let e = min(min(q.x, q.y), min(g.w - 9.0 - q.x, g.w - 9.0 - q.y));
    if (k == 4) {
        return step(1.0, e);
    }
    return clamp((e - 4.0) / 28.0, 0.0, 1.0);
}

fn grid_height(p: vec2<f32>, k: i32) -> f32 {
    let g = river.grids[k];
    let q = (p - g.xy) / g.z - 0.5;
    let i = vec2<i32>(floor(q));
    let f = q - floor(q);
    let a = textureLoad(river_heights, i, k, 0).r;
    let b = textureLoad(river_heights, i + vec2<i32>(1, 0), k, 0).r;
    let c = textureLoad(river_heights, i + vec2<i32>(0, 1), k, 0).r;
    let d = textureLoad(river_heights, i + vec2<i32>(1, 1), k, 0).r;
    return mix(mix(a, b, f.x), mix(c, d, f.x), f.y);
}

struct Live {
    height: f32,
    looks: vec4<f32>,
    flows: vec4<f32>,
};

fn live_at(p: vec2<f32>, all: bool) -> Live {
    var out = Live(0.0, vec4<f32>(0.0), vec4<f32>(0.0));
    var rest = 1.0;
    for (var k = 0; k < 5; k++) {
        let w = rest * grid_share(p, k);
        if (w <= 0.0) {
            continue;
        }
        let g = river.grids[k];
        let uv = (p - g.xy) / (g.z * 512.0);
        out.height += w * grid_height(p, k);
        out.flows += w * textureSampleLevel(river_flows, ibl_sampler, uv, k, 0.0);
        if (all) {
            out.looks += w * textureSampleLevel(river_looks, ibl_sampler, uv, k, 0.0);
        }
        rest -= w;
        if (rest < 0.002) {
            break;
        }
    }
    let sum = max(1.0 - rest, 1e-4);
    return Live(out.height / sum, out.looks / sum, out.flows / sum);
}

// How much the lake's waves are on it at `p`, 0 to 1.
fn lake_share(p: vec2<f32>, l: Live) -> f32 {
    let low = p - river.lake.xy;
    let high = river.lake.zw - p;
    let inside = min(min(low.x, low.y), min(high.x, high.y));
    let level = river.info.y;
    return smoothstep(0.0, 1.0, inside) * smoothstep(-0.16, 0.06, level - (l.height - l.flows.z))
        * (1.0 - smoothstep(0.15, 0.45, abs(l.height - level)));
}

// What the lake's surface is at `p` over its level at rest.
fn live_rise(p: vec2<f32>) -> f32 {
    let l = live_at(p, false);
    return clamp(l.height - river.info.y, -0.4, 0.4) * lake_share(p, l);
}

@vertex
fn vs_river(@builtin(vertex_index) index: u32, @builtin(instance_index) tile: u32) -> WaterOutput {
    // Each grid's draw starts 81 corners on from the last's.
    let corner = index % 81u;
    let t = river_tiles[index / 81u * 4096u + tile];
    let g = river.grids[index / 81u];
    let at = vec2<u32>(t & 255u, (t >> 8u) & 255u) * 8u + vec2<u32>(corner % 9u, corner / 9u);
    let p = g.xy + (vec2<f32>(at) + 0.5) * g.z;
    let l = live_at(p, true);
    let share = lake_share(p, l);
    var y = l.height + live_chop(p, l, g.z);
    if (share > 0.0) {
        y += share * (wave_height(p, g.z) + ripples_at(p).x);
    }
    var out: WaterOutput;
    out.world_position = vec3<f32>(p.x, y, p.y);
    out.clip_position = water.view_proj * vec4<f32>(out.world_position, 1.0);
    return out;
}

// Seconds the live water carries a pattern before it starts again: short,
// since the flow it's slid by changes, and is different a step away.
const LIVE_TURN: f32 = 0.6;
const FROTH_TURN: f32 = 0.4;

// How far ahead of elsewhere its patterns are at the fragment, in turns.
var<private> live_late: f32;

// `flow_phase` for what goes at `v` at `p`: no two places start again at
// once, so it never shows as a beat.
// The same for froth, which starts again sooner: it pops, and eddies would
// draw it out into curls.
fn froth_phase(i: i32, v: vec2<f32>) -> vec4<f32> {
    let t = river.info.x / FROTH_TURN + live_late + 0.5 * f32(i);
    let through = fract(t);
    let turn = floor(t) - 64.0 * floor(t / 64.0);
    return vec4<f32>(v * ((through - 0.5) * FROTH_TURN), turn, 1.0 - abs(2.0 * through - 1.0));
}

fn live_phase(i: i32, v: vec2<f32>) -> vec4<f32> {
    let t = river.info.x / LIVE_TURN + live_late + 0.5 * f32(i);
    let through = fract(t);
    let turn = floor(t) - 64.0 * floor(t / 64.0);
    return vec4<f32>(v * ((through - 0.5) * LIVE_TURN), turn, 1.0 - abs(2.0 * through - 1.0));
}

// How the water goes at the fragment.
var<private> live_flow: vec2<f32>;

// Its froth's bubbles there, light and dark.
var<private> live_grain: f32 = 0.5;
// How white its edge is, where it thins out against the ground.
var<private> live_line: f32 = 1.0;

// Its froth's holes, carried by what the water does now, and popping and
// forming as it goes.
fn live_lace(p: vec2<f32>, pixel: f32) -> f32 {
    var sum = vec2<f32>(0.0);
    for (var i = 0; i < 2; i++) {
        let phase = froth_phase(i, live_flow);
        // One of the two is enough where it's most of it: it stays crisp.
        let w = smoothstep(0.38, 0.62, phase.w);
        if (w > 0.0) {
            sum += w * froth_at(p - phase.xy + phase.z * vec2<f32>(1.9, 7.1), pixel);
        }
    }
    live_grain = sum.y;
    return sum.x;
}

// What runs is ruffled: the slopes of small steep waves, sharp on top, from
// a hand's width to a finger's, and what a pixel loses of them.
fn live_ripples(q: vec2<f32>, pixel: f32, rough: f32) -> vec3<f32> {
    var out = vec3<f32>(0.0);
    var cells = 3.1;
    var steep = 0.21;
    for (var i = 0u; i < 4u; i++) {
        let keep = shows(cells, pixel);
        if (keep > 0.0) {
            let turned = vec2<f32>(0.8 * q.x - 0.6 * q.y, 0.6 * q.x + 0.8 * q.y);
            let n = sloped_noise(select(q, turned, (i & 1u) == 1u) * cells + f32(i) * 7.3, 131u + i);
            // Ridged, half of it: a crest is sharper than a trough.
            let ridge = n.yz * mix(1.0, -1.7 * clamp(n.x * 5.0, -1.0, 1.0), 0.5);
            let way = select(ridge, vec2<f32>(0.8 * ridge.x + 0.6 * ridge.y, 0.8 * ridge.y - 0.6 * ridge.x), (i & 1u) == 1u);
            out += vec3<f32>(way * (steep * rough * keep), 0.0);
        }
        out.z += 0.4 * steep * steep * rough * rough * (1.0 - keep * keep);
        cells *= 2.45;
        steep *= 0.93;
    }
    return out;
}

// How far broken water heaves, finer than the grids have it: metres.
fn live_chop(p: vec2<f32>, l: Live, cell: f32) -> f32 {
    let wild = clamp(l.looks.w, 0.0, 1.0) * smoothstep(0.06, 0.25, l.flows.z);
    if (wild < 0.02 || cell > 0.13) {
        return 0.0;
    }
    live_late = 0.9 * decal_noise(p * 0.22, 81u);
    var sum = 0.0;
    for (var i = 0; i < 2; i++) {
        let phase = live_phase(i, l.flows.xy);
        let q = p - phase.xy + phase.z * vec2<f32>(3.3, 8.7);
        sum += phase.w * (abs(decal_noise(q * 2.6, 141u)) * -1.1 + 0.42 + 0.5 * decal_noise(q * 5.5, 142u));
    }
    return sum * 0.085 * wild;
}

fn live_shape(p: vec2<f32>, l: Live, dx: vec2<f32>, dy: vec2<f32>) -> WaterShape {
    var s = WaterShape(l.looks.xy, 0.0, 0.0, 0.0, 0.0);
    let pixel = max(length(dx), length(dy));
    let speed = length(l.flows.xy);
    let share = lake_share(p, l);
    let wild = clamp(l.looks.w, 0.0, 1.0);
    if (share > 0.0) {
        for (var i = 0; i < 8; i++) {
            let w = water.waves[i];
            let theta = dot(w.xy, p) + w.w;
            let steep = length(w.xy) * w.z * share;
            let keep = pixel_keeps(w.xy, dx, dy);
            s.slope -= w.xy * (w.z * share * keep * (sin(theta) + steep * sin(2.0 * theta)));
            s.crest += steep * cos(theta) * keep;
            s.lost += 0.5 * steep * steep * (1.0 - keep * keep);
        }
        s.crest /= max(water.more.y, 1e-4);
        let carried = smoothstep(0.04, 0.2, speed);
        if (carried < 1.0) {
            let c = chops_at(p, dx, dy, 1.0);
            s.slope += c.xy * (share * (1.0 - carried));
            s.lost += c.z * (share * (1.0 - carried));
        }
        let near = 1.0 - smoothstep(1.0, 4.0, pixel / max(water.ripples.z, 1e-3));
        let r = ripples_at(p).yz * near * share;
        s.slope += r;
        s.stirred = length(r);
    }
    // What runs is ruffled by its own going: finer than the grid, and
    // carried by it.
    let rough = (clamp(0.16 + 0.5 * speed, 0.0, 1.0) + 0.7 * wild) * smoothstep(0.04, 0.25, speed + wild);
    if (rough > 0.0) {
        for (var i = 0; i < 2; i++) {
            let phase = live_phase(i, l.flows.xy);
            let w = smoothstep(0.25, 0.75, phase.w);
            if (w > 0.0) {
                let q = p - phase.xy + phase.z * vec2<f32>(5.1, 2.3);
                let r = live_ripples(q, pixel, rough);
                s.slope += r.xy * sqrt(w);
                s.lost += r.z * w;
            }
        }
    }
    // None to speak of on what's only wet.
    let much = clamp(l.looks.z, 0.0, 1.0);
    s.churn = much * (0.42 + 0.30 * much) * smoothstep(0.015, 0.07, l.flows.z);
    return s;
}

@fragment
fn fs_river(in: WaterOutput) -> @location(0) vec4<f32> {
    let p = in.world_position.xz;
    let dx = dpdx(p);
    let dy = dpdy(p);
    let pixel = max(length(dx), length(dy));
    let l = live_at(p, true);
    live_flow = l.flows.xy;
    // (Gently: what's late by more here than a step away is drawn out.)
    live_late = 0.9 * decal_noise(p * 0.22, 81u);
    // Where it ends against a stone its mesh may be drawn up the face, over
    // the water that stands before it: that isn't water.
    let side = normalize(cross(dpdx(in.world_position), dpdy(in.world_position)));
    if (abs(side.y) < 0.6 && l.flows.w < 0.97) {
        let out = normalize(side.xz) * select(-0.1, 0.1, side.y > 0.0);
        let before = live_at(p + out, false);
        // (What runs down from water to water is.)
        if (before.flows.w > 0.35 && live_at(p - out, false).flows.w < 0.9) {
            discard;
        }
    }
    // Nor is what hangs down a cliff from a wet ledge to the water below:
    // what runs over a stone goes faster.
    if (abs(side.y) < 0.4 && dot(l.flows.xy, l.flows.xy) < 1.0 && (l.flows.w < 0.97 || l.flows.z < 0.12)) {
        discard;
    }
    // And so is a sheet of it on the rock the lake laps at.
    if (abs(side.y) < 0.75 && l.flows.z < 0.2 && abs(l.height - river.info.y) < 1.5) {
        discard;
    }
    var shape = live_shape(p, l, dx, dy);
    // A scrap of it that leans on the rock isn't foam, and water that stands
    // in the grass has none round it.
    var lies = mix(smoothstep(0.6, 0.88, abs(side.y)), 1.0, smoothstep(0.9, 1.0, l.flows.w) * smoothstep(0.1, 0.4, l.flows.z));
    lies = mix(1.0, lies, 1.0 - smoothstep(0.8, 1.5, abs(l.height - river.info.y)));
    live_line = lies * max(lake_share(p, l), smoothstep(0.12, 0.45, length(l.flows.xy)));
    // Deep water that laps at a face of rock has no more than a thread of it.
    live_line *= 1.0 - 0.75 * smoothstep(0.12, 0.4, l.flows.z);
    shape.churn *= lies;
    let uv = in.clip_position.xy / vec2<f32>(textureDimensions(scene_depth));
    if (river.info.w > 0.0 && eye_depth(uv) > 0.0) {
        return vec4<f32>(from_below(in, shape), 1.0);
    }
    return vec4<f32>(from_above(in, shape, pixel), 1.0);
}

// How much of it `amount` of foam hides where its froth is `pattern`: thin
// froth is a net of bubbles round holes, and only thick is white all over.
fn live_foam(amount: f32, pattern: f32) -> f32 {
    let soft = mix(0.10, 0.22, amount);
    return mix(0.62, 0.97, amount) * smoothstep(1.02 - amount - soft, 1.02 - amount + soft, pattern)
        * smoothstep(0.02, 0.22, amount);
}
