// ---------------------------------------------------------------------------
// combustion.wgsl — draws burning gas (ADR-0130): a march through its box
// that adds what it gives off and what it scatters, and hides what it
// covers, as far as the nearest thing in the scene. Then its sparks.
// Appended to see_through.wgsl and what that's appended to, for the
// scene's depth, its sun, its sky and its haze, and to combustion_look.wgsl.
// ---------------------------------------------------------------------------

struct FireDraw {
    view_proj: mat4x4<f32>,
    // The camera, and metres a pixel a metre off. Its axes; w of the last two half the view's width
    // and height over its depth.
    // `forward.w` is 1 for one that goes over the view models.
    eye: vec4<f32>,
    forward: vec4<f32>,
    right: vec4<f32>,
    up: vec4<f32>,
    // The box's low corner, and metres a cell.
    low: vec4<f32>,
    // Its cells, and its tick.
    n: vec4<i32>,
    look: FireLook,
    // detail, seconds since it was lit, sparks' size, seconds a shutter is
    // open.
    more: vec4<f32>,
    // Where it comes from, and how far from there the world doesn't hide
    // one that goes over the view models.
    muzzle: vec4<f32>,
};

struct FireSpark {
    at: vec4<f32>,
    going: vec4<f32>,
};

@group(0) @binding(40) var<uniform> fire: FireDraw;
@group(0) @binding(41) var fire_clamped: sampler;
@group(0) @binding(42) var fire_wrapped: sampler;
@group(0) @binding(43) var fire_gas: texture_3d<f32>;
@group(0) @binding(44) var fire_vel: texture_3d<f32>;
@group(0) @binding(45) var fire_sunlit: texture_3d<f32>;
@group(0) @binding(46) var fire_glow: texture_3d<f32>;
@group(0) @binding(47) var fire_full: texture_3d<f32>;
@group(0) @binding(48) var fire_noise: texture_3d<f32>;
@group(0) @binding(49) var<storage, read> fire_sparks: array<FireSpark>;
@group(0) @binding(50) var<storage, read> fire_blue: array<f32>;
// The world's depth, where `scene_depth` is the view models'.
@group(0) @binding(51) var fire_world: texture_2d<f32>;

// How much of what's at `p`, `depth` metres off, the world hides from one
// that goes over the view models: nothing near the muzzle, which may be
// poked into a wall, and all that's behind something farther from it.
fn fire_hidden(p: vec3<f32>, depth: f32, world: f32) -> f32 {
    if (depth <= world) {
        return 0.0;
    }
    return smoothstep(0.7, 1.0, distance(p, fire.muzzle.xyz) / fire.muzzle.w);
}

const BOX = array<u32, 36>(
    0u, 2u, 1u, 1u, 2u, 3u, 4u, 5u, 6u, 5u, 7u, 6u,
    0u, 1u, 4u, 1u, 5u, 4u, 2u, 6u, 3u, 3u, 6u, 7u,
    0u, 4u, 2u, 2u, 4u, 6u, 1u, 3u, 5u, 3u, 7u, 5u,
);

// The far sides of its box: there's one behind every pixel it covers,
// from within it too.
@vertex
fn vs_fire(@builtin(vertex_index) index: u32) -> @builtin(position) vec4<f32> {
    let k = BOX[index];
    let corner = vec3<f32>(f32(k & 1u), f32((k >> 1u) & 1u), f32(k >> 2u));
    let p = fire.low.xyz + corner * vec3<f32>(fire.n.xyz) * fire.low.w;
    return fire.view_proj * vec4<f32>(p, 1.0);
}

// Folds the grid is too coarse for: where the gas is looked up is stirred
// by noise that goes with it. The noise is carried for a while and begun
// again, out of sight, under another that's halfway (as streams' ripples
// are, ADR-0113).
fn fire_folds(p: vec3<f32>, n: vec3<f32>) -> vec4<f32> {
    var v = textureSampleLevel(fire_vel, fire_clamped, p / n, 0.0).xyz / fire.low.w;
    let lasts = 0.05 * sqrt(n.y * fire.low.w);
    // A jet would carry it so far that neighbours had nothing in common.
    v *= 1.0 / (1.0 + length(v) * lasts / 12.0);
    var sum = vec4<f32>(0.0);
    for (var k = 0; k < 2; k++) {
        let round = fire.more.y / lasts + 0.5 * f32(k);
        let since = fract(round) - 0.5;
        let start = floor(round) * 0.381 + f32(k) * 0.17;
        let q = (p - v * (since * lasts)) / 64.0;
        let weight = 1.0 - 2.0 * abs(since);
        sum += weight * (textureSampleLevel(fire_noise, fire_wrapped, q * 1.1 + start, 0.0)
            + 0.5 * textureSampleLevel(fire_noise, fire_wrapped, q * 2.3 - start, 0.0));
    }
    return sum;
}

// The sun behind smoke shines through its edges, and on its own it's even.
fn fire_phase(cosine: f32) -> f32 {
    let g = 0.55;
    let lobe = (1.0 - g * g) / pow(1.0 + g * g - 2.0 * g * cosine, 1.5);
    return mix(1.0, lobe, 0.35) / (4.0 * PI);
}

// Where a pixel's march begins: blue noise, so that what's left of its
// steps is as fine as can be, another every tick.
fn fire_jitter(pixel: vec2<f32>) -> f32 {
    let at = vec2<u32>(pixel) & vec2<u32>(63u);
    return fract(fire_blue[at.y * 64u + at.x] + 0.618034 * f32(fire.n.w & 63));
}

// Smoke thins toward the box's open sides, or they'd be seen.
fn fire_ends(p: vec3<f32>, n: vec3<f32>) -> f32 {
    let up = select(min(p.y, n.y - p.y), n.y - p.y, fire.look.burns.w > 0.5);
    let off = min(min(p.x, n.x - p.x), min(p.z, n.z - p.z));
    return smoothstep(0.02, 0.16, min(off / min(n.x, n.z), up / n.y));
}

@fragment
fn fs_fire(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let n = vec3<f32>(fire.n.xyz);
    let cell = fire.low.w;
    let size = vec2<f32>(textureDimensions(scene_depth));
    let ndc = position.xy / size * vec2<f32>(2.0, -2.0) + vec2<f32>(-1.0, 1.0);
    // A metre of depth along it, so how far it's gone is its depth.
    let ray = fire.forward.xyz + fire.right.xyz * (ndc.x * fire.right.w)
        + fire.up.xyz * (ndc.y * fire.up.w);
    let long = length(ray);
    let way = ray / cell;
    let eye = (fire.eye.xyz - fire.low.xyz) / cell;
    let inverse = 1.0 / select(way, vec3<f32>(1e-6), abs(way) < vec3<f32>(1e-6));
    let a = -eye * inverse;
    let b = (n - eye) * inverse;
    let first = min(a, b);
    let last = max(a, b);
    let behind = textureLoad(scene_depth, vec2<i32>(position.xy), 0).r;
    let over = fire.forward.w > 0.5;
    let world = textureLoad(fire_world, vec2<i32>(position.xy), 0).r;
    let near = max(max(first.x, max(first.y, first.z)), 0.02);
    let far = min(min(last.x, min(last.y, last.z)), behind);
    if (far <= near) {
        discard;
    }

    let span = far - near;
    let steps = clamp(ceil(span * length(way) / 0.85), 1.0, 320.0);
    let step = span / steps;
    let metres = step * long;

    var sun = vec3<f32>(0.0);
    if (lighting.shadow_caster_index >= 0) {
        let light = lights[lighting.shadow_caster_index];
        let toward = -normalize(light.pos_or_dir.xyz);
        // Scattered more than once it's brighter than once.
        sun = light.color_intensity.rgb * light.color_intensity.w
            * (3.0 * fire_phase(dot(toward, ray / long)));
    }
    let sky = 0.6 * irradiance(vec3<f32>(0.0, 1.0, 0.0)) + 0.4 * irradiance(vec3<f32>(0.0, -1.0, 0.0));

    var color = vec3<f32>(0.0);
    var through = 1.0;
    var deep = 0.0;
    var weight = 0.0;
    var t = near + step * fire_jitter(position.xy);
    for (var i = 0.0; i < steps; i += 1.0) {
        if (t >= far) {
            break;
        }
        var p = eye + way * t;
        let here = t;
        t += step;
        if (textureLoad(fire_full, vec3<i32>(p * 0.25), 0).r <= 1e-4) {
            continue;
        }
        var bumps = 0.0;
        if (fire.more.x > 0.0) {
            let folds = fire_folds(p, n);
            p += folds.xyz * (1.5 * fire.more.x);
            bumps = folds.w * fire.more.x;
        }
        var gas = max(textureSampleLevel(fire_gas, fire_clamped, p / n, 0.0), vec4<f32>(0.0));
        gas.z *= max(1.0 + 1.3 * bumps, 0.0);
        gas.w *= max(1.0 + 1.3 * bumps, 0.0);
        gas.x *= 1.0 + 0.22 * bumps;
        gas.z *= fire_ends(p, n);
        gas.w *= fire_ends(p, n);
        if (over && here > world) {
            gas *= 1.0 - fire_hidden(fire.eye.xyz + ray * here, here, world);
        }
        let hides = fire_hides(gas, fire.look);
        var gives = fire_glows(gas, fire.look);
        if (hides <= 1e-4 && gives.b <= 1e-5) {
            continue;
        }
        let smoke = fire.look.hides.y * gas.z;
        let white = fire.look.hides.z;
        let sunlit = textureSampleLevel(fire_sunlit, fire_clamped, p / n, 0.0).r;
        let glow = textureSampleLevel(fire_glow, fire_clamped, p / n, 0.0);
        gives += smoke * white * (sun * sunlit + sky * glow.a + glow.rgb);
        let part = exp(-hides * metres);
        // What a step gives off, less what it hides of it itself.
        let over = select(metres, (1.0 - part) / max(hides, 1e-6), hides * metres > 1e-3);
        color += through * gives * over;
        deep += through * (1.0 - part) * here;
        weight += through * (1.0 - part);
        through *= part;
        if (through < 0.004) {
            through = 0.0;
            break;
        }
    }
    // The haze between it and the camera.
    let covers = 1.0 - through;
    let middle = fire.eye.xyz + ray * select(0.5 * (near + far), deep / max(weight, 1e-6), weight > 1e-4);
    let haze = apply_haze(vec3<f32>(0.0), middle);
    let seen = apply_haze(color, middle) - haze + haze * covers;
    return vec4<f32>(min(seen, vec3<f32>(3e4)), covers);
}

struct SparkOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) at: vec2<f32>,
    @location(1) @interpolate(flat) color: vec3<f32>,
    // Its middle, and how far off that is.
    @location(2) @interpolate(flat) middle: vec4<f32>,
};

// A spark, drawn out as far as it goes while a shutter is open, and as
// bright as the smoke before it lets through.
@vertex
fn vs_spark(
    @builtin(vertex_index) index: u32,
    @builtin(instance_index) instance: u32,
) -> SparkOutput {
    var out: SparkOutput;
    out.position = vec4<f32>(0.0, 0.0, -1.0, 1.0);
    let s = fire_sparks[instance];
    if (s.going.w <= 0.0) {
        return out;
    }
    let world = fire.low.xyz + s.at.xyz;
    let depth = dot(world - fire.eye.xyz, fire.forward.xyz);
    if (depth < 0.1) {
        return out;
    }
    let pixel = depth * fire.eye.w;
    let wide = max(0.5 * fire.more.z, 0.75 * pixel);
    let drawn = vec2<f32>(dot(s.going.xyz, fire.right.xyz), dot(s.going.xyz, fire.up.xyz));
    let speed = length(drawn);
    let way = select(vec2<f32>(0.0, 1.0), drawn / max(speed, 1e-5), speed > 1e-4);
    let runs = 0.5 * speed * fire.more.w;
    let corners = array<u32, 6>(0u, 1u, 2u, 2u, 1u, 3u);
    let k = corners[index];
    let c = vec2<f32>(f32(k & 1u), f32(k >> 1u)) * 2.0 - 1.0;
    let off = way * (c.y * (wide + runs)) + vec2<f32>(way.y, -way.x) * (c.x * wide);
    let p = world + fire.right.xyz * off.x + fire.up.xyz * off.y;

    let n = vec3<f32>(fire.n.xyz);
    var at = s.at.xyz / fire.low.w;
    let toward = (fire.eye.xyz - world) / fire.low.w;
    let go = toward / max(length(toward), 1e-3) * 2.0;
    var hides = 0.0;
    for (var i = 0; i < 24; i++) {
        at += go;
        if (any(at < vec3<f32>(0.0)) || any(at > n)) {
            break;
        }
        hides += fire.look.hides.y * textureSampleLevel(fire_gas, fire_clamped, at / n, 0.0).z;
    }
    // One finer than a pixel gives off as much less.
    let share = (0.5 * fire.more.z / wide) * (wide / (wide + runs));
    let fades = smoothstep(0.0, 0.25, s.going.w);
    out.position = fire.view_proj * vec4<f32>(p, 1.0);
    out.at = c;
    out.middle = vec4<f32>(world, depth);
    out.color = planck(s.at.w) * (fire.look.hides.w * 14.0 * pow(share, 0.6) * fades
        * exp(-hides * 2.0 * fire.low.w));
    return out;
}

@fragment
fn fs_spark(in: SparkOutput) -> @location(0) vec4<f32> {
    let edge = max(1.0 - in.at.x * in.at.x, 0.0) * max(1.0 - in.at.y * in.at.y, 0.0);
    if (fire.forward.w > 0.5) {
        let pixel = vec2<i32>(in.position.xy);
        let world = textureLoad(fire_world, pixel, 0).r;
        if (textureLoad(scene_depth, pixel, 0).r < in.middle.w) {
            discard;
        }
        return vec4<f32>(in.color * (edge * (1.0 - fire_hidden(in.middle.xyz, in.middle.w, world))), 0.0);
    }
    return vec4<f32>(in.color * edge, 0.0);
}
