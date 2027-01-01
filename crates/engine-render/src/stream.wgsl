// ---------------------------------------------------------------------------
// stream.wgsl — running water (ADR-0113): a stream's sheet, from a level
// brook to a fall, drawn by gpu/streams.rs. Appended to water.wgsl, whose
// light, reflections and refraction it shares; its `water` holds its own
// numbers:
//   extent: x its length, y its speed on the level, z how far its patterns
//     have run since the sim began (at that speed), w how deep it is.
//   more: x roughness. y the level of the water it runs into, under which
//     it's that water's and not drawn; far down for none.
//   look: x chop. y foam. z how much of the screen it reflects.
// ---------------------------------------------------------------------------

struct StreamInput {
    // xyz: on the surface. w: how fast it runs there in the middle, m/s.
    @location(0) position_speed: vec4<f32>,
    // xyz: out of it. w: from -1 at the left edge to 1 at the right.
    @location(1) normal_across: vec4<f32>,
    // xyz: level, across it, to the right. w: its width.
    @location(2) side_width: vec4<f32>,
    // x: metres from its start. y: seconds from there. z: how thick it is.
    // w: how white it has become.
    @location(3) along: vec4<f32>,
};

struct StreamOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) world_position: vec3<f32>,
    @location(1) speed: f32,
    @location(2) normal: vec3<f32>,
    @location(3) across: f32,
    @location(4) side: vec3<f32>,
    @location(5) width: f32,
    @location(6) along: vec4<f32>,
};

@vertex
fn vs_stream(in: StreamInput) -> StreamOutput {
    var out: StreamOutput;
    out.world_position = in.position_speed.xyz;
    out.speed = in.position_speed.w;
    out.normal = in.normal_across.xyz;
    out.across = in.normal_across.w;
    out.side = in.side_width.xyz;
    out.width = in.side_width.w;
    out.along = in.along;
    out.clip_position = water.view_proj * vec4<f32>(out.world_position, 1.0);
    return out;
}

// Smooth noise and its slopes along x and y, one cell a unit, -1 to 1.
fn sloped_noise(p: vec2<f32>, seed: u32) -> vec3<f32> {
    let i = vec2<i32>(floor(p));
    let f = p - floor(p);
    let s = f * f * (3.0 - 2.0 * f);
    let ds = 6.0 * f * (1.0 - f);
    let a = decal_hash(i, seed);
    let b = decal_hash(i + vec2<i32>(1, 0), seed);
    let c = decal_hash(i + vec2<i32>(0, 1), seed);
    let d = decal_hash(i + vec2<i32>(1, 1), seed);
    let k = a - b - c + d;
    return 2.0 * vec3<f32>(
        a + (b - a) * s.x + (c - a) * s.y + k * s.x * s.y - 0.5,
        ds.x * (b - a + k * s.y),
        ds.y * (c - a + k * s.x),
    );
}

// How much of a pattern `cells` to a metre a pixel `pixel` wide shows.
fn shows(cells: f32, pixel: f32) -> f32 {
    return 1.0 - smoothstep(0.25, 0.75, cells * pixel);
}

// What runs with the water at `q`, metres across it and along it as far as
// it would run on the level in the time it has run: the slopes of its
// surface, and in z what a pixel loses of them.
fn running_slopes(q: vec2<f32>, pixel: vec2<f32>, rough: f32) -> vec3<f32> {
    var out = vec3<f32>(0.0);
    var cells = 1.5;
    var steep = 0.34;
    let wide = max(pixel.x, pixel.y);
    for (var i = 0u; i < 4u; i++) {
        let n = sloped_noise(q * vec2<f32>(cells * 1.25, cells) + f32(i) * 7.3, 51u + i);
        let keep = shows(cells, wide);
        // A noise's slopes are about twice its height a cell.
        out += vec3<f32>(n.yz * (0.4 * steep * rough * keep), 0.0);
        out.z += 0.1 * steep * steep * rough * rough * (1.0 - keep * keep);
        cells *= 2.35;
        steep *= 0.9;
    }
    return out;
}

// How thick the white of falling water is at `q`, 0 to 1: threads drawn
// out along it, in bunches.
fn threads(q: vec2<f32>, pixel: f32) -> f32 {
    let sway = decal_noise(q * vec2<f32>(0.9, 1.4), 61u) * 0.35;
    let a = vec2<f32>(q.x + sway, q.y);
    let bunch = decal_noise(a * vec2<f32>(1.6, 0.9), 62u);
    let strand = decal_noise(a * vec2<f32>(5.5, 1.9), 63u) * shows(5.5, pixel);
    let fine = decal_noise(a * vec2<f32>(15.0, 4.0), 64u) * shows(15.0, pixel);
    let drops = decal_noise(a * vec2<f32>(34.0, 13.0), 65u) * shows(34.0, pixel);
    return clamp(0.5 + 0.3 * bunch + 0.34 * strand + 0.24 * fine + 0.14 * drops, 0.0, 1.0);
}

// Foam riding level water at `q`, 0 to 1.
fn rafts(q: vec2<f32>, pixel: f32) -> f32 {
    let push = vec2<f32>(decal_noise(q * 1.3, 66u), decal_noise(q * 1.3 + 9.0, 67u));
    let a = q + push * 0.3;
    let big = 1.0 - abs(decal_noise(a * vec2<f32>(3.0, 1.7), 68u));
    let small = 1.0 - abs(decal_noise(a * vec2<f32>(8.5, 5.0) + push, 69u));
    let fine = 1.0 - abs(decal_noise(a * vec2<f32>(24.0, 15.0), 70u));
    let all = (big * 0.48 + small * 0.33 + fine * 0.19 - 0.42) / 0.5;
    return mix(0.5, clamp(all, 0.0, 1.0), shows(5.0, pixel));
}

// The scene behind `uv`, and how far along the view it is.
struct Behind {
    color: vec3<f32>,
    point: vec3<f32>,
    depth: f32,
};

fn behind_at(uv: vec2<f32>, size: vec2<f32>) -> Behind {
    let depth = textureLoad(scene_depth, vec2<i32>(uv * size), 0).r;
    return Behind(
        textureSampleLevel(scene_color, ibl_sampler, uv, 0.0).rgb, scene_point(uv, depth), depth
    );
}

@fragment
fn fs_stream(in: StreamOutput) -> @location(0) vec4<f32> {
    let world = in.world_position;
    if (world.y < water.more.y - 0.04) {
        discard;
    }
    let v = normalize(water.eye.xyz - world);
    let out_of = normalize(in.normal);
    let side = normalize(in.side);
    let way = normalize(cross(out_of, side));
    let drop = max(-way.y, 0.0);
    let free = smoothstep(0.5, 0.8, drop);
    let here = view_depth(world);
    let across = in.across * in.width * 0.5;
    let level = water.extent.y;
    let quick = in.speed / level;

    // A pixel, across it and along it. Time stretches with speed, so what
    // runs with the water is drawn out as it speeds up.
    let reach = vec2<f32>(
        length(vec2<f32>(dpdx(across), dpdy(across))),
        length(vec2<f32>(dpdx(in.along.x), dpdy(in.along.x))),
    );
    let pixel = vec2<f32>(reach.x, reach.y / quick);
    let wide = max(pixel.x, pixel.y);
    let run = vec2<f32>(across, in.along.y * level - water.extent.z);
    // The banks hold it back: what's near them falls behind the middle.
    let behind_by = vec2<f32>(0.0, -0.6 * in.across * in.across * level);
    let rough = water.look.x * clamp(0.35 + 0.65 * quick, 0.3, 2.2);
    var slopes = vec3<f32>(0.0);
    var thread = 0.0;
    var raft = 0.0;
    for (var i = 0; i < 2; i++) {
        let phase = flow_phase(i, behind_by);
        let q = run - phase.xy + phase.z * vec2<f32>(5.1, 2.3);
        let s = running_slopes(q, pixel, rough);
        slopes += vec3<f32>(s.xy * sqrt(phase.w), s.z * phase.w);
        if (free > 0.0) {
            thread += phase.w * threads(q, wide);
        }
        if (free < 1.0) {
            raft += phase.w * rafts(q, wide);
        }
    }
    // Over a stony bed it stands in humps that stay where they are.
    let humps = sloped_noise(vec2<f32>(across * 1.1, in.along.x * 0.8), 71u).yz
        * (0.11 * water.look.x * clamp(quick - 0.6, 0.0, 1.5) * (1.0 - free));
    let n_up = out_of * select(-1.0, 1.0, dot(out_of, v) > 0.0);
    var n = normalize(n_up - side * (slopes.x + humps.x) - way * (slopes.y / quick + humps.y));
    n = normalize(n + v * max(0.03 - dot(n, v), 0.0));
    let alpha = water.more.x * water.more.x;
    let roughness = clamp(sqrt(sqrt(alpha * alpha + slopes.z)), 0.045, 1.0);

    // What's behind it, straight and bent.
    let size = vec2<f32>(textureDimensions(scene_depth));
    let plain_uv = in.clip_position.xy / size;
    let plain = behind_at(plain_uv, size);
    let plain_path = max(plain.depth - here, 0.0) / max(dot(-v, lighting.shadow_forward.xyz), 0.05);
    var back = plain;
    let bent = refract(-v, n, 1.0 / water.absorb.w);
    let flat_bent = refract(-v, n_up, 1.0 / water.absorb.w);
    let goes = min(plain_path, 2.0);
    let clip = water.view_proj * vec4<f32>(world + bent * goes, 1.0);
    let flat_clip = water.view_proj * vec4<f32>(world + flat_bent * goes, 1.0);
    if (clip.w > 0.0 && flat_clip.w > 0.0) {
        let off = (clip.xy / clip.w - flat_clip.xy / flat_clip.w) * vec2<f32>(0.5, -0.5);
        let uv = clamp(plain_uv + off, 0.5 / size, 1.0 - 0.5 / size);
        let found = behind_at(uv, size);
        if (found.depth > here) {
            back = found;
        }
    }
    // Through the water to the bed, or through a fall's sheet.
    let sheet = in.along.z / max(abs(dot(v, out_of)), 0.2);
    let path = mix(distance(back.point, world), min(sheet, distance(back.point, world)), free);
    let shallow = plain_path * abs(dot(v, out_of));

    // White water: what it has become on the way here, and where it's thin
    // over stones.
    let thin = (1.0 - smoothstep(0.0, 0.07 + 0.05 * quick, shallow)) * 0.55 * (1.0 - free);
    let white = clamp(in.along.w + thin * water.look.y * clamp(quick - 0.5, 0.0, 1.0), 0.0, 1.0);
    let riding = smoothstep(1.0 - white, 1.25 - 0.9 * white, raft) * smoothstep(0.0, 0.2, white);
    let falling_white = smoothstep(0.62 - 0.52 * white, 0.95 - 0.45 * white, thread);
    let foam = clamp(mix(riding * 0.95, falling_white, free), 0.0, 1.0);

    // A fall's edges are ragged, and thin out as it falls: it parts round
    // what isn't there. Its film fades out on its banks.
    let ragged = 0.34 * (1.0 - thread);
    let edge = 1.0 - smoothstep(0.72 - ragged, 1.0 - ragged * 0.6, abs(in.across));
    var cover = mix(smoothstep(0.0, 0.025, shallow), edge * mix(0.35, 1.0, smoothstep(0.25, 0.55, thread)), free);
    cover *= smoothstep(0.0, 1.2, in.along.x)
        * mix(smoothstep(0.0, 0.8, water.extent.x - in.along.x), 1.0, free);
    if (cover < 0.01) {
        discard;
    }

    let day = daylight(world, true);
    let haze = apply_haze(vec3<f32>(0.0), world);
    let k = thickness_of();
    let body = max(back.color - haze, vec3<f32>(0.0)) * exp(-k * path);
    let glow = water_glow(day.sky + day.sun, 0.0, bent, path);

    let fresnel = reflectance(dot(n, v), roughness) * (1.0 - 0.6 * free);
    var r = reflect(-v, n);
    r = normalize(r + n_up * max(0.02 - dot(r, n_up), 0.0));
    var mirrored = vec4<f32>(0.0);
    if (water.look.z > 0.0 && fresnel > 0.02 && free < 0.5 && foam < 0.9) {
        mirrored = march(world + n_up * 0.02, r, true);
        mirrored.a *= water.look.z;
    }
    let sky = water_environment(r, roughness, world);

    var lit: VertexOutput;
    lit.clip_position = in.clip_position;
    lit.world_position = world;
    lit.world_normal = n_up;
    var s: Surface;
    s.n = normalize(mix(n, n_up, 0.3 * foam));
    s.geometric_normal = n_up;
    s.v = v;
    s.roughness = mix(roughness, 0.9, foam);
    s.metallic = 0.0;
    s.occlusion = 1.0;
    let f = (water.absorb.w - 1.0) / (water.absorb.w + 1.0);
    see_through_f0 = f * f;
    let white_color = vec3<f32>(0.86);
    let direct = water_lights(lit, s, white_color * foam);
    // Spray lets light through from behind: what the sun puts on the far
    // side of a fall shows on this one.
    let through = day.sun * (free * 0.55 * foam * smoothstep(0.35, -0.3, dot(n_up, water.sun.xyz)));
    // Threads stand off the sheet, and darken what's between them.
    let relief = mix(1.0, 0.55 + 0.6 * thread, free);

    let bare = 1.0 - foam;
    let entered = (1.0 - fresnel) * bare;
    let own = glow * entered + sky * (fresnel * (1.0 - mirrored.a) * bare)
        + white_color * foam * relief * (day.sky + through) + direct * relief;
    let color = apply_haze(own, world) + body * entered
        + max(mirrored.rgb - haze, vec3<f32>(0.0)) * (fresnel * mirrored.a * bare);
    return vec4<f32>(mix(plain.color, color, cover), 1.0);
}
