// ---------------------------------------------------------------------------
// water.wgsl — bodies of water (ADR-0111), drawn over the finished opaque
// scene in the see-through pass. gpu/water.rs appends it, after
// water_waves.wgsl, to the static shader with its pbr_fragment.wgsl and
// see_through.wgsl, whose lighting group it shares; its own numbers are
// group 0, bindings 4 and 5.
// ---------------------------------------------------------------------------

// The ripples' heights and their slopes along x and z, a texel a cell.
@group(0) @binding(5)
var ripple_cells: texture_2d<f32>;

// Height and slope of the ripples at `p`.
fn ripples_at(p: vec2<f32>) -> vec3<f32> {
    let n = i32(water.ripples.w);
    if (n == 0) {
        return vec3<f32>(0.0);
    }
    let at = (p - water.ripples.xy) / water.ripples.z;
    if (any(at < vec2<f32>(0.0)) || any(at >= vec2<f32>(f32(n - 1)))) {
        return vec3<f32>(0.0);
    }
    let i = vec2<i32>(floor(at));
    let f = at - floor(at);
    let a = textureLoad(ripple_cells, i, 0).xyz;
    let b = textureLoad(ripple_cells, i + vec2<i32>(1, 0), 0).xyz;
    let c = textureLoad(ripple_cells, i + vec2<i32>(0, 1), 0).xyz;
    let d = textureLoad(ripple_cells, i + vec2<i32>(1, 1), 0).xyz;
    return mix(mix(a, b, f.x), mix(c, d, f.x), f.y);
}

// The mesh: a grid round the camera, even for 36 cells each way and then
// each a little larger than the last, cut to the volume's rectangle.
const GRID: i32 = 128;
const EVEN: f32 = 36.0;
const GROWTH: f32 = 1.06;

// How far along an axis line `i` of the grid is, and how far apart lines
// are there.
fn grid_line(i: i32) -> vec2<f32> {
    let a = abs(f32(i));
    let over = max(a - EVEN, 0.0);
    let scale = pow(GROWTH, over);
    let far = min(a, EVEN) + GROWTH * (scale - 1.0) / (GROWTH - 1.0);
    return vec2<f32>(sign(f32(i)) * far, scale) * water.extent.z;
}

struct WaterOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) world_position: vec3<f32>,
};

@vertex
fn vs_water(@builtin(vertex_index) index: u32) -> WaterOutput {
    let side = 2 * GRID + 1;
    let x = grid_line(i32(index) % side - GRID);
    let z = grid_line(i32(index) / side - GRID);
    let low = water.center.xz - water.extent.xy;
    let high = water.center.xz + water.extent.xy;
    // On the world's own grid, so the mesh doesn't slide under the waves.
    let middle = round(clamp(water.eye.xz, low, high) / water.extent.z) * water.extent.z;
    let p = clamp(middle + vec2<f32>(x.x, z.x), low, high);
    let y = water.center.y + wave_height(p, max(x.y, z.y)) + ripples_at(p).x;
    var out: WaterOutput;
    out.world_position = vec3<f32>(p.x, y, p.y);
    out.clip_position = water.view_proj * vec4<f32>(out.world_position, 1.0);
    return out;
}

@vertex
fn vs_underwater(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let p = vec2<f32>(f32((index << 1u) & 2u), f32(index & 2u));
    return vec4<f32>(p * 2.0 - 1.0, 0.0, 1.0);
}

// The world point at `uv` of the frame, `depth` metres along the view.
fn scene_point(uv: vec2<f32>, depth: f32) -> vec3<f32> {
    let ndc = vec2<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    let far = water.inverse_view_proj * vec4<f32>(ndc, 0.5, 1.0);
    let ray = far.xyz / far.w;
    return water.eye.xyz + ray * (depth / dot(ray, lighting.shadow_forward.xyz));
}

// How far under the surface the view through `uv` starts, on the near
// plane; negative over it, and out of the volume. A frame half under is
// cut along the line this crosses zero on, by what draws the surface and
// what draws the water in front of it alike.
fn eye_depth(uv: vec2<f32>) -> f32 {
    let ndc = vec2<f32>(uv.x * 2.0 - 1.0, 1.0 - uv.y * 2.0);
    let near = water.inverse_view_proj * vec4<f32>(ndc, 0.0, 1.0);
    let p = water.eye.xyz + near.xyz / near.w;
    if (any(abs(p.xz - water.center.xz) > water.extent.xy) || p.y < water.center.w) {
        return -1.0;
    }
    return water.center.y + wave_height(p.xz, 0.0) + ripples_at(p.xz).x - p.y;
}

// The surface at a point as a pixel sees it: `dx` and `dy` are how far a
// pixel reaches along the water each way.
struct WaterShape {
    slope: vec2<f32>,
    // The slopes within the pixel, squared: they roughen it instead.
    lost: f32,
    // Where the waves pile up, 1 the most they could.
    crest: f32,
    // How steep the ripples are.
    stirred: f32,
    // How white what falls in makes it.
    churn: f32,
};

// What a pixel keeps of a wave it's a good part of.
fn pixel_keeps(k: vec2<f32>, dx: vec2<f32>, dy: vec2<f32>) -> f32 {
    let a = dot(k, dx);
    let b = dot(k, dy);
    return exp(-0.13 * (a * a + b * b));
}

// Each chop's phase pushed about, so a dozen sines don't show as rows.
fn chop_warp(p: vec2<f32>) -> vec2<f32> {
    let q = p * 0.45 + water.more.zw * 0.45;
    return vec2<f32>(decal_noise(q, 11u), decal_noise(q * 1.7 + 5.0, 12u)) * 2.4;
}

// Patches the wind roughens more, and less, drifting over it.
fn chop_gust(p: vec2<f32>) -> f32 {
    let g = decal_noise(p * 0.07 + water.more.zw * 0.12, 13u);
    return 1.0 + 0.55 * g;
}

// The chop at `p`: its slopes, and those a pixel loses, squared. `more`
// times as high as it is elsewhere.
fn chops_at(p: vec2<f32>, dx: vec2<f32>, dy: vec2<f32>, more: f32) -> vec3<f32> {
    let warp = chop_warp(p);
    let gust = chop_gust(p) * more;
    var s = vec3<f32>(0.0);
    for (var i = 0; i < 12; i++) {
        let w = water.chops[i];
        let push = select(warp.x, warp.y, (i & 1) == 1) * (0.6 + 0.07 * f32(i));
        let steep = length(w.xy) * w.z * gust;
        let keep = pixel_keeps(w.xy, dx, dy);
        s -= vec3<f32>(w.xy * (w.z * gust * keep * sin(dot(w.xy, p) + w.w + push)), 0.0);
        s.z += 0.5 * steep * steep * (1.0 - keep * keep);
    }
    return s;
}

// The flow at `p`, where there's any.
fn flow_at(p: vec2<f32>) -> vec2<f32> {
    if (water.flow.w > 0.0) {
        return water_flow(p);
    }
    return vec2<f32>(0.0);
}

// How white the water is where something falls into it, 0 to 1: most along
// the foot of the fall, and trailing off down its jet.
fn churn_at(p: vec2<f32>, goes: vec2<f32>) -> f32 {
    var churn = 0.0;
    for (var i = 0; i < i32(water.flow.z); i++) {
        let m = water.mouths[2 * i];
        let n = water.mouths[2 * i + 1];
        let off = p - m.xy;
        let along = dot(off, m.zw);
        let across = max(abs(dot(off, vec2<f32>(-m.w, m.z))) - 0.4 * n.y, 0.0);
        let d = length(vec2<f32>(along * select(1.4, 0.75, along > 0.0), across)) / (0.5 * n.y + 0.4);
        let trail = 0.62 * smoothstep(0.1, 0.9, length(goes) / max(n.x, 1e-3)) * step(0.0, along);
        churn = max(churn, n.z * max(exp(-d * d), trail));
    }
    return churn;
}

// Foam's lace at `p`, carried by the flow there.
fn carried_lace(p: vec2<f32>, pixel: f32) -> f32 {
    let goes = flow_at(p);
    if (dot(goes, goes) < 1e-4) {
        return lace(p, pixel);
    }
    var sum = 0.0;
    for (var i = 0; i < 2; i++) {
        let phase = flow_phase(i, goes);
        sum += phase.w * lace(p - phase.xy + phase.z * vec2<f32>(1.9, 7.1), pixel);
    }
    return sum;
}

fn water_shape(p: vec2<f32>, dx: vec2<f32>, dy: vec2<f32>) -> WaterShape {
    var s = WaterShape(vec2<f32>(0.0), 0.0, 0.0, 0.0, 0.0);
    for (var i = 0; i < 8; i++) {
        let w = water.waves[i];
        let theta = dot(w.xy, p) + w.w;
        let steep = length(w.xy) * w.z;
        let keep = pixel_keeps(w.xy, dx, dy);
        s.slope -= w.xy * (w.z * keep * (sin(theta) + steep * sin(2.0 * theta)));
        s.crest += steep * cos(theta) * keep;
        s.lost += 0.5 * steep * steep * (1.0 - keep * keep);
    }
    s.crest /= max(water.more.y, 1e-4);
    let goes = flow_at(p);
    let churn = churn_at(p, goes);
    if (water.flow.w > 0.0 && dot(goes, goes) > 1e-4) {
        for (var i = 0; i < 2; i++) {
            let phase = flow_phase(i, goes);
            let c = chops_at(p - phase.xy + phase.z * vec2<f32>(3.7, 5.3), dx, dy, 1.0 + 2.2 * churn);
            // Two half shown add up to less than one shown whole.
            s.slope += c.xy * sqrt(phase.w);
            s.lost += c.z * phase.w;
        }
    } else {
        let c = chops_at(p, dx, dy, 1.0);
        s.slope += c.xy;
        s.lost += c.z;
    }
    let pixel = max(length(dx), length(dy));
    let near = 1.0 - smoothstep(1.0, 4.0, pixel / max(water.ripples.z, 1e-3));
    let r = ripples_at(p).yz * near;
    s.slope += r;
    s.stirred = length(r);
    s.churn = churn;
    return s;
}

// How many times brighter than even the sun is at `bed`, `deep` metres
// down, for the waves over it: where the surface is bent like a lens it
// draws the light together. `pixel` is how wide a pixel is there.
fn caustic(bed: vec3<f32>, deep: f32, pixel: f32) -> f32 {
    let down = refract(-water.sun.xyz, vec3<f32>(0.0, 1.0, 0.0), 1.0 / water.absorb.w);
    let p = bed.xz - down.xz / min(down.y, -0.2) * -deep;
    let blur = max(pixel, 0.012 * deep);
    var bend = vec3<f32>(0.0);
    for (var i = 0; i < 8; i++) {
        let w = water.waves[i];
        let k2 = dot(w.xy, w.xy);
        let c = w.z * cos(dot(w.xy, p) + w.w) * exp(-0.5 * k2 * blur * blur);
        bend += vec3<f32>(w.x * w.x, w.y * w.y, w.x * w.y) * c;
    }
    let warp = chop_warp(p);
    let gust = chop_gust(p);
    for (var i = 0; i < 12; i++) {
        let w = water.chops[i];
        let push = select(warp.x, warp.y, (i & 1) == 1) * (0.6 + 0.07 * f32(i));
        let k2 = dot(w.xy, w.xy);
        let c = w.z * gust * cos(dot(w.xy, p) + w.w + push) * exp(-0.5 * k2 * blur * blur);
        bend += vec3<f32>(w.x * w.x, w.y * w.y, w.x * w.y) * c;
    }
    if (water.ripples.w > 0.0 && pixel < 2.0 * water.ripples.z) {
        let c = water.ripples.z;
        let x = ripples_at(p + vec2<f32>(c, 0.0)).yz - ripples_at(p - vec2<f32>(c, 0.0)).yz;
        let z = ripples_at(p + vec2<f32>(0.0, c)).yz - ripples_at(p - vec2<f32>(0.0, c)).yz;
        bend -= vec3<f32>(x.x, z.y, 0.5 * (x.y + z.x)) / (2.0 * c);
    }
    // Light bent by a slope lands that times the depth times 1 - 1/n off.
    let reach = deep * (1.0 - 1.0 / water.absorb.w);
    let m = vec2<f32>(1.0) - bend.xy * reach;
    let area = abs(m.x * m.y - bend.z * bend.z * reach * reach);
    let bright = 1.0 / max(area, 0.14);
    // A bed right under the surface has none yet, and a deep one only a
    // glow.
    return mix(1.0, min(bright, 6.0), smoothstep(0.0, 0.25, deep) * exp(-0.18 * deep));
}

// The sky along `dir` and what the light probes add to it (pbr_fragment's
// `image_based_lighting`, before the surface's response).
fn water_environment(dir: vec3<f32>, roughness: f32, position: vec3<f32>) -> vec3<f32> {
    let lod = roughness * lighting.ibl.w;
    var light = textureSampleLevel(ibl_specular, ibl_sampler, environment_dir(dir), lod).rgb
        * lighting.ibl.x;
    let blend = lighting.ibl_b.w;
    if (blend > 0.0) {
        let b = textureSampleLevel(ibl_specular_b, ibl_sampler, environment_dir_b(dir), lod).rgb;
        light = mix(light, b * lighting.ibl_b.x, blend);
    }
    if (lighting.ground.w > 0.0) {
        light += lighting.ground.rgb * ground_lobe(dir.y, lod);
    }
    if (lighting.probe_count.x > 0.0) {
        let probe = gather_probes(position, vec3<f32>(0.0, 1.0, 0.0), dir, lod);
        light = light * (probe.visibility_specular + 1.0 - probe.weight)
            + probe.local_specular + lighting.probe_bounce.rgb * probe.bounce_specular;
    }
    return light;
}

// What light there is on a level surface at `p`, as the radiance a white
// one would have: the sky's, and the sun's.
struct Daylight {
    sky: vec3<f32>,
    sun: vec3<f32>,
};

// `shadowed` by what's over `p`, or not: what a whole view of water gives
// back is lit from all over, not from one point of it.
fn daylight(p: vec3<f32>, shadowed: bool) -> Daylight {
    let up = vec3<f32>(0.0, 1.0, 0.0);
    var day: Daylight;
    see_through_f0 = 0.0;
    day.sky = image_based_lighting(up, up, up, p, vec3<f32>(1.0), 1.0, 0.0, 1.0, 0.0);
    day.sun = vec3<f32>(0.0);
    if (water.sun.w >= 0.0) {
        let light = lights[u32(water.sun.w)];
        day.sun = light.color_intensity.rgb
            * (light.color_intensity.w * max(water.sun.y, 0.0) / PI);
        if (shadowed) {
            day.sun *= shadow_visibility(p, up, water.sun.xyz);
        }
    }
    return day;
}

// How much a metre of it takes from what goes through.
fn thickness_of() -> vec3<f32> {
    return water.absorb.rgb + vec3<f32>(water.scatter.w);
}

// What the water itself sends back over `far` metres along `dir`, from
// `deep` metres under the surface, lit by `day` from above: less where
// it's deeper, where less of it gets to.
fn water_glow(day: vec3<f32>, deep: f32, dir: vec3<f32>, far: f32) -> vec3<f32> {
    let k = thickness_of();
    let along = max(k * (1.0 - dir.y), vec3<f32>(1e-4));
    return water.scatter.rgb * water.scatter.w * day * exp(-k * max(deep, 0.0))
        * (1.0 - exp(-along * far)) / along;
}

// The light that reaches `deep` metres down, as a share of what there is
// at the top.
fn light_down(deep: f32) -> vec3<f32> {
    return exp(-thickness_of() * max(deep, 0.0));
}

// How much brighter the sun's caustics make what's at `p`, all its light
// counted.
fn caustics_at(p: vec3<f32>, deep: f32, pixel: f32, day: Daylight) -> f32 {
    if (water.look.w <= 0.0 || water.sun.w < 0.0 || deep <= 0.0) {
        return 1.0;
    }
    let sun = dot(day.sun, vec3<f32>(0.33));
    let all = sun + dot(day.sky, vec3<f32>(0.33));
    return 1.0 + water.look.w * (sun / max(all, 1e-5)) * (caustic(p, deep, pixel) - 1.0);
}

const MARCH_STEPS: i32 = 36;
const MARCH_REFINE: i32 = 6;
const MARCH_FAR: f32 = 90.0;

// How sure what's found at `uv` is: less toward the frame's edge, past which
// there's nothing to find, and less the more the ray comes back at the eye.
fn march_sure(uv: vec2<f32>, toward: f32) -> f32 {
    let rim = min(uv, 1.0 - uv);
    return smoothstep(0.0, 0.12, rim.x) * smoothstep(0.0, 0.2, rim.y)
        * (1.0 - smoothstep(0.3, 0.8, -toward));
}

// The frame at `uv`, a little blurred: a ripple mirrors a spread of it, and
// what's far off in it is finer than the pixels that look.
fn march_color(uv: vec2<f32>, blur: f32) -> vec3<f32> {
    let d = vec2<f32>(blur) / vec2<f32>(textureDimensions(scene_depth));
    return 0.25 * (textureSampleLevel(scene_color, ibl_sampler, uv + d * vec2<f32>(0.9, 0.4), 0.0).rgb
        + textureSampleLevel(scene_color, ibl_sampler, uv + d * vec2<f32>(-0.4, 0.9), 0.0).rgb
        + textureSampleLevel(scene_color, ibl_sampler, uv + d * vec2<f32>(-0.9, -0.4), 0.0).rgb
        + textureSampleLevel(scene_color, ibl_sampler, uv + d * vec2<f32>(0.4, -0.9), 0.0).rgb);
}

// What's on screen along `dir` from `from`: its color, and how sure it is,
// 0 for nothing. Steps along the ray's line in the frame, always the same
// ones for the same pixel, and then halves the step that went behind
// something. `above` looks for what's over the water, and otherwise for
// what's under.
fn march(from_point: vec3<f32>, dir: vec3<f32>, above: bool) -> vec4<f32> {
    let size = vec2<f32>(textureDimensions(scene_depth));
    let forward = lighting.shadow_forward.xyz;
    let toward = dot(dir, forward);
    let here = view_depth(from_point);
    var far = MARCH_FAR;
    if (toward < 0.0) {
        far = min(far, (here * 0.9) / -toward);
    }
    let a = water.view_proj * vec4<f32>(from_point, 1.0);
    let b = water.view_proj * vec4<f32>(from_point + dir * far, 1.0);
    let uv_a = a.xy / a.w * vec2<f32>(0.5, -0.5) + 0.5;
    let way = b.xy / b.w * vec2<f32>(0.5, -0.5) + 0.5 - uv_a;
    // Up to the frame's edge.
    let edge = select(vec2<f32>(0.0), vec2<f32>(1.0), way > vec2<f32>(0.0));
    let reach = (edge - uv_a) / select(way, vec2<f32>(1e-6), abs(way) < vec2<f32>(1e-6));
    let last = clamp(min(reach.x, reach.y), 0.0, 1.0);
    let level = water.center.y;
    var t0 = 0.0;
    var clear = true;
    var ended = 0.0;
    var ended_uv = uv_a;
    for (var i = 1; i <= MARCH_STEPS; i++) {
        let s = f32(i) / f32(MARCH_STEPS);
        let t = last * s * (0.35 + 0.65 * s);
        let uv = uv_a + way * t;
        let depth = 1.0 / mix(1.0 / a.w, 1.0 / b.w, t);
        let there = textureLoad(scene_depth, vec2<i32>(min(uv * size, size - 1.0)), 0).r;
        let behind = depth > there;
        // Once behind something near it may meet what's behind that: no
        // crossing to look for then, just how far behind it is here.
        if (behind) {
            var lo = t0;
            var hi = t;
            for (var k = 0; k < select(0, MARCH_REFINE, clear); k++) {
                let mid = 0.5 * (lo + hi);
                let m_uv = uv_a + way * mid;
                let m_depth = 1.0 / mix(1.0 / a.w, 1.0 / b.w, mid);
                let m_there = textureLoad(scene_depth, vec2<i32>(min(m_uv * size, size - 1.0)), 0).r;
                if (m_depth > m_there) {
                    hi = mid;
                } else {
                    lo = mid;
                }
            }
            let h_uv = uv_a + way * hi;
            let h_depth = 1.0 / mix(1.0 / a.w, 1.0 / b.w, hi);
            let h_there = textureLoad(scene_depth, vec2<i32>(min(h_uv * size, size - 1.0)), 0).r;
            let before = 1.0 / mix(1.0 / a.w, 1.0 / b.w, lo);
            // How thick things are taken to be: what the ray passes behind
            // by more than this isn't what it hits.
            let thick = 0.3 + 0.04 * h_there + 2.0 * abs(h_depth - before);
            let point = scene_point(h_uv, h_there);
            let side = select((point.y < level + 0.1), (point.y > level - 0.1), above);
            if (h_depth - h_there < thick && side) {
                let color = march_color(h_uv, clamp(0.12 * distance(point, from_point), 0.0, 3.0));
                return vec4<f32>(color, march_sure(h_uv, toward));
            }
        }
        clear = !behind;
        t0 = t;
        ended = select(0.0, there, behind);
        ended_uv = uv;
    }
    // It went out of the frame, or as far as it's followed, behind what's
    // in the distance there: a hillside behind trees, which it does meet.
    if (ended > 12.0 && ended < 1e4) {
        let point = scene_point(ended_uv, ended);
        if (above && point.y > level + 0.1) {
            return vec4<f32>(march_color(ended_uv, 3.0),
                march_sure(ended_uv, toward));
        }
    }
    return vec4<f32>(0.0);
}

// Foam's lace: how high `amount` of it, 0 to 1, must be for it to show.
fn lace(p: vec2<f32>, pixel: f32) -> f32 {
    let drift = water.more.zw;
    let push = vec2<f32>(decal_noise(p * 1.1 + drift * 0.3, 21u), decal_noise(p * 1.1 - drift * 0.2, 22u));
    let q = p * 2.3 + push * 0.8 + drift * 0.15;
    // Ridges between bubbles' rafts, at two sizes.
    let big = 1.0 - abs(decal_noise(q, 23u));
    let small = 1.0 - abs(decal_noise(q * 3.1 + push, 24u));
    let fine = 1.0 - abs(decal_noise(q * 9.0, 25u));
    let seen = 1.0 - smoothstep(0.03, 0.15, pixel);
    let all = (big * 0.5 + small * 0.33 + fine * 0.17 - 0.42) / 0.5;
    return mix(0.5, clamp(all, 0.0, 1.0), seen);
}

fn bubble_hash2(c: vec2<i32>, seed: u32) -> vec2<f32> {
    let q = bitcast<vec2<u32>>(c);
    var h = q.x * 0x8da6b343u + q.y * 0xd8163841u + seed * 0xcb1ab31fu;
    h = (h ^ (h >> 16u)) * 0x7feb352du;
    h = (h ^ (h >> 15u)) * 0x846ca68bu;
    h = h ^ (h >> 16u);
    return vec2<f32>(f32(h & 0xffffu), f32(h >> 16u)) / 65535.0;
}

// Cells like those of a raft of bubbles: how far from the middle of the
// one `p` is in, and how far inside its wall, 0 on it.
fn bubble_cells(p: vec2<f32>, seed: u32) -> vec2<f32> {
    let i = vec2<i32>(floor(p));
    let f = p - floor(p);
    var near = vec2<f32>(8.0);
    // None's far enough from the middle of its square for more than the
    // four about `p` to matter.
    let first = select(vec2<i32>(-1), vec2<i32>(0), f > vec2<f32>(0.5));
    for (var k = 0; k < 4; k++) {
        let o = first + vec2<i32>(k & 1, k >> 1u);
        let h = bubble_hash2(i + o, seed);
        let at = vec2<f32>(o) + 0.18 + 0.64 * h - f;
        let d = dot(at, at);
        near = select(vec2<f32>(near.x, min(near.y, d)), vec2<f32>(d, near.x), d < near.x);
    }
    let r = sqrt(near);
    return vec2<f32>(r.x, r.y - r.x);
}

// Broken water's froth at `p`: in x how thick it must be to show there, 0
// to 1, holes of every size open in it as it thins; in y its bubbles' own
// light and dark.
fn froth_at(p: vec2<f32>, pixel: f32) -> vec2<f32> {
    let push = vec2<f32>(decal_noise(p * 2.1, 121u), decal_noise(p * 2.1 + 9.0, 122u))
        + 0.5 * vec2<f32>(decal_noise(p * 6.3, 123u), decal_noise(p * 6.3 + 9.0, 124u));
    let q = p + push * 0.11;
    let big = 1.0 - bubble_cells(q * 4.1, 125u).y;
    var sum = vec2<f32>(big * big, 1.0) * 0.36;
    let mid = shows(11.0, pixel);
    if (mid > 0.0) {
        let c = 1.0 - bubble_cells(q * 11.0 + push, 127u).y;
        sum += vec2<f32>(c * c, 1.0) * (0.36 * mid);
    }
    let fine = shows(31.0, pixel);
    var grain = 0.5;
    if (fine > 0.0) {
        let c = bubble_cells(p * 31.0 + push * 2.0, 129u);
        sum += vec2<f32>(1.0 - c.y, 1.0) * (0.28 * fine);
        // Its smallest are only a sparkle.
        let tiny = shows(74.0, pixel);
        grain += 0.16 * fine * (0.45 - c.x) + 0.22 * tiny * decal_noise(p * 74.0, 131u)
            + 0.2 * fine * decal_noise(p * 23.0, 132u);
    }
    // It lies thicker here and thinner there.
    grain += 0.22 * decal_noise(q * 4.7, 133u) + 0.3 * (big - 0.62);
    return vec2<f32>(clamp((sum.x / sum.y - 0.18) / 0.66, 0.0, 1.0), clamp(grain, 0.0, 1.0));
}

// Every light at the surface, as `direct_light` without emission.
fn water_lights(in: VertexOutput, s: Surface, albedo: vec3<f32>) -> vec3<f32> {
    var radiance = vec3<f32>(0.0);
    if (CLUSTERED) {
        let base = cluster_at(in.clip_position.xy, in.world_position);
        let head = clusters[base];
        for (var w = head & 255u; w < ((head >> 8u) & 255u); w++) {
            for (var bits = clusters[base + 1u + w]; bits != 0u; bits &= bits - 1u) {
                radiance += light_radiance(w * 32u + firstTrailingBit(bits), in, s, albedo);
            }
        }
        return radiance;
    }
    for (var i = 0u; i < lighting.count; i++) {
        radiance += light_radiance(i, in, s, albedo);
    }
    return radiance;
}

fn reflectance(cos_in: f32, roughness: f32) -> f32 {
    let edge = (water.absorb.w - 1.0) / (water.absorb.w + 1.0);
    let f0 = edge * edge;
    return f0 + (max(1.0 - roughness, f0) - f0) * pow(clamp(1.0 - cos_in, 0.0, 1.0), 5.0);
}

// The surface from above.
fn from_above(in: WaterOutput, shape: WaterShape, pixel: f32) -> vec3<f32> {
    let world = in.world_position;
    let size = vec2<f32>(textureDimensions(scene_depth));
    let texel = vec2<i32>(in.clip_position.xy);
    let v = normalize(water.eye.xyz - world);
    let here = view_depth(world);
    let up = vec3<f32>(0.0, 1.0, 0.0);
    var n = normalize(vec3<f32>(-shape.slope.x, 1.0, -shape.slope.y));
    // None faces away from who sees it.
    n = normalize(n + v * max(0.03 - dot(n, v), 0.0));
    let alpha = water.more.x * water.more.x;
    let roughness = clamp(sqrt(sqrt(alpha * alpha + shape.lost)), 0.045, 1.0);

    // Through it: where the bent view comes out, unless that's of
    // something on this side of the water.
    let straight = textureLoad(scene_depth, texel, 0).r;
    let bent = refract(-v, n, 1.0 / water.absorb.w);
    let forward = lighting.shadow_forward.xyz;
    let plain_path = max(straight - here, 0.0) / max(dot(-v, forward), 0.05);
    let goes = world + bent * min(plain_path, 8.0);
    let clip = water.view_proj * vec4<f32>(goes, 1.0);
    let plain_uv = in.clip_position.xy / size;
    // Level water bends the view too; what the waves add to that is what
    // shows, and a bed seen where it is joins the shore where it is.
    let flat_bent = refract(-v, up, 1.0 / water.absorb.w);
    let flat_clip = water.view_proj * vec4<f32>(world + flat_bent * min(plain_path, 8.0), 1.0);
    var uv = plain_uv;
    if (clip.w > 0.0 && flat_clip.w > 0.0) {
        uv += (clip.xy / clip.w - flat_clip.xy / flat_clip.w) * vec2<f32>(0.5, -0.5);
    }
    uv = clamp(uv, 0.5 / size, 1.0 - 0.5 / size);
    let corner = vec2<i32>(floor(uv * size - 0.5));
    let last = vec2<i32>(size) - 1;
    var nearest = 1e30;
    for (var k = 0; k < 4; k++) {
        let t = clamp(corner + vec2<i32>(k & 1, k >> 1u), vec2<i32>(0), last);
        nearest = min(nearest, textureLoad(scene_depth, t, 0).r);
    }
    var behind = textureLoad(scene_depth, vec2<i32>(uv * size), 0).r;
    var bed = scene_point(uv, behind);
    if (nearest < here * 0.999 || bed.y > world.y + 0.02) {
        uv = plain_uv;
        behind = straight;
        bed = scene_point(uv, behind);
    }
    let through = textureSampleLevel(scene_color, ibl_sampler, uv, 0.0).rgb;
    let path = max(distance(bed, world), 0.0) * step(here, behind);
    let deep = max(world.y - bed.y, 0.0);

    let day = daylight(world, true);
    let haze = apply_haze(vec3<f32>(0.0), world);
    let k = thickness_of();
    let lens = caustics_at(bed, deep, pixel + 0.5 * water.eye.w * path, day);
    let bed_color = max(through - haze, vec3<f32>(0.0)) * exp(-k * path) * light_down(deep * 0.8)
        * lens;
    let glow = water_glow(day.sky + day.sun, 0.0, bent, path);

    // What it reflects: what's on screen, and the sky and the probes.
    let fresnel = reflectance(dot(n, v), roughness);
    var r = reflect(-v, n);
    r = normalize(vec3<f32>(r.x, max(r.y, 0.02 + 0.5 * abs(min(r.y, 0.0))), r.z));
    var mirrored = vec4<f32>(0.0);
    if (water.look.z > 0.0 && fresnel > 0.015) {
        mirrored = march(world + up * 0.01, r, true);
        mirrored.a *= water.look.z;
    }
    let sky = water_environment(r, roughness, world);

    // Foam: along whatever it's shallow over, on the crests, and where
    // it's stirred up. Thin water over a slope or along a hull.
    let shallow = min(max(world.y - scene_point(plain_uv, straight).y, 0.0), plain_path * 0.7);
    let surge = 0.75 + 0.25 * decal_noise(world.xz * 0.8 + water.more.zw * 0.6, 31u);
    // Right where it thins out to nothing there's only a film, so its edge
    // is soft.
    let film = smoothstep(0.0, 0.02, shallow);
    let shore = (1.0 - smoothstep(0.0, max(water.look.x * surge, 1e-4), shallow)) * film;
    let breaking = water.look.y * smoothstep(1.0 - 0.75 * water.look.y, 1.15, shape.crest * 1.25);
    let stirred = 0.55 * smoothstep(0.16, 0.5, shape.stirred);
    let amount = clamp(max(shore * step(1e-5, water.look.x) * 0.8, max(max(breaking, stirred), shape.churn)), 0.0, 1.0);
    var foam = 0.0;
    if (amount > 0.0) {
        let pattern = carried_lace(world.xz, pixel);
        foam = mix(0.85, 0.97, shape.churn) * smoothstep(1.0 - amount, 1.3 - amount, pattern) * smoothstep(0.0, 0.25, amount);
    }

    var lit: VertexOutput;
    lit.clip_position = in.clip_position;
    lit.world_position = world;
    lit.world_normal = up;
    var s: Surface;
    s.n = normalize(mix(n, up, 0.5 * foam));
    s.geometric_normal = up;
    s.v = v;
    s.roughness = mix(roughness, 0.9, foam);
    s.metallic = 0.0;
    s.occlusion = 1.0;
    let edge = (water.absorb.w - 1.0) / (water.absorb.w + 1.0);
    see_through_f0 = edge * edge;
    let white = vec3<f32>(0.8);
    let direct = water_lights(lit, s, white * foam);

    let bare = 1.0 - foam;
    let shine = fresnel * film;
    let entered = (1.0 - shine) * bare;
    let own = glow * entered + sky * (shine * (1.0 - mirrored.a) * bare)
        + white * foam * day.sky + direct;
    return apply_haze(own, world) + bed_color * entered
        + max(mirrored.rgb - haze, vec3<f32>(0.0)) * (shine * mirrored.a * bare);
}

// The surface from under it: the world over it through Snell's window, and
// past that the bed, mirrored.
fn from_below(in: WaterOutput, shape: WaterShape) -> vec3<f32> {
    let world = in.world_position;
    let ray = normalize(world - water.eye.xyz);
    var n = normalize(vec3<f32>(shape.slope.x, -1.0, shape.slope.y));
    n = normalize(n - ray * max(0.03 + dot(n, ray), 0.0));
    let ior = water.absorb.w;
    let day = daylight(world, false);
    let light = day.sky + day.sun;
    let cos_in = max(dot(-ray, n), 0.0);
    let sin2 = ior * ior * (1.0 - cos_in * cos_in);
    let cos_out = sqrt(max(1.0 - sin2, 0.0));
    var mirror = 1.0;
    var out = vec3<f32>(0.0);
    if (sin2 < 1.0) {
        mirror = reflectance(cos_out, 0.0);
        let bent = refract(ray, n, ior);
        var sky = water_environment(bent, 0.0, world);
        if (water.sun.w >= 0.0) {
            // The sun itself, as wide as the waves spread it.
            let close = max(dot(bent, water.sun.xyz), 0.0);
            sky += day.sun * 12.0 * pow(close, 900.0);
        }
        let over = march(world, bent, true);
        out = mix(sky, over.rgb, over.a) * (1.0 - mirror);
    }
    let r = reflect(ray, n);
    let bed = march(world - vec3<f32>(0.0, 0.01, 0.0), r, false);
    // As far off as the bed is, or as far as there's any light from.
    let down = max(world.y - water.center.w, 0.0);
    let far = min(down / max(-r.y, 0.05), 40.0);
    let k = thickness_of();
    let mirrored = mix(vec3<f32>(0.0), bed.rgb * exp(-k * far) * light_down(down * 0.8), bed.a)
        + water_glow(light, 0.0, r, far);
    out += mirrored * mirror;
    let path = distance(world, water.eye.xyz);
    return out * exp(-k * path) + water_glow(light, world.y - water.eye.y, ray, path);
}

@fragment
fn fs_water(in: WaterOutput) -> @location(0) vec4<f32> {
    let p = in.world_position.xz;
    let dx = dpdx(p);
    let dy = dpdy(p);
    let pixel = max(length(dx), length(dy));
    let shape = water_shape(p, dx, dy);
    let uv = in.clip_position.xy / vec2<f32>(textureDimensions(scene_depth));
    if (eye_depth(uv) > 0.0) {
        return vec4<f32>(from_below(in, shape), 1.0);
    }
    return vec4<f32>(from_above(in, shape, pixel), 1.0);
}

// The water between a camera in it and what it sees there, drawn before
// the surface, which then covers what's over it.
@fragment
fn fs_underwater(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let size = vec2<f32>(textureDimensions(scene_depth));
    let uv = position.xy / size;
    let sunk = eye_depth(uv);
    if (sunk <= 0.0) {
        discard;
    }
    let eye = water.eye.xyz;
    let texel = vec2<i32>(position.xy);
    let there = scene_point(uv, textureLoad(scene_depth, texel, 0).r);
    let ray = normalize(there - eye);
    // No farther than the volume goes.
    let low = vec3<f32>(water.center.x - water.extent.x, water.center.w, water.center.z - water.extent.y);
    let high = vec3<f32>(
        water.center.x + water.extent.x, water.center.y + water.extent.w, water.center.z + water.extent.y
    );
    let safe = select(ray, vec3<f32>(1e-6), abs(ray) < vec3<f32>(1e-6));
    let out = max((low - eye) / safe, (high - eye) / safe);
    let whole = distance(there, eye);
    let path = min(whole, max(min(out.x, min(out.y, out.z)), 0.0));
    let day = daylight(vec3<f32>(eye.x, water.center.y, eye.z), false);
    let k = thickness_of();
    var color = textureLoad(scene_color, texel, 0).rgb;
    let deep = water.center.y - there.y;
    if (path >= whole - 1e-3 && deep > 0.0) {
        color *= light_down(deep * 0.8) * caustics_at(there, deep, water.eye.w * whole, day);
    }
    color = color * exp(-k * path)
        + water_glow(day.sky + day.sun, water.center.y - eye.y, ray, path);
    // The line of water along the lens.
    return vec4<f32>(color * (0.55 + 0.45 * smoothstep(0.0, 0.004, sunk)), 1.0);
}
