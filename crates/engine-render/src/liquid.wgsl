// ---------------------------------------------------------------------------
// liquid.wgsl — shades the surface liquid_splat.wgsl and liquid_filter.wgsl
// made of a liquid's particles, over the scene and the lake. Appended to
// water.wgsl, whose light it's seen by; `water` holds its fluid.
// ---------------------------------------------------------------------------

struct LiquidLook {
    // x: how much of it is body, not glass, 0 to 1. y: metres in which
    // that shows, or a fall's pool's level. z: how white its air makes it.
    // w: 1 for a fall, 2 with its pool.
    body: vec4<f32>,
};

@group(0) @binding(16) var liquid_surface: texture_2d<f32>;
@group(0) @binding(17) var liquid_front: texture_2d<f32>;
@group(0) @binding(18) var liquid_thickness: texture_2d<f32>;
// The scene's depth with the lake's surface in it.
@group(0) @binding(20) var liquid_behind: texture_2d<f32>;
@group(0) @binding(19) var<uniform> liquid: LiquidLook;

fn liquid_point(c: vec2<i32>, size: vec2<f32>) -> vec4<f32> {
    let d = textureLoad(liquid_surface, clamp(c, vec2<i32>(0), vec2<i32>(size) - 1), 0).r;
    return vec4<f32>(scene_point((vec2<f32>(c) + 0.5) / size, d), d);
}

// How the surface goes along `way` at `here`: toward whichever side is
// nearer in depth, so none goes over an edge.
fn liquid_slope(c: vec2<i32>, here: vec4<f32>, way: vec2<i32>, size: vec2<f32>) -> vec3<f32> {
    let a = liquid_point(c + way, size);
    let b = liquid_point(c - way, size);
    let da = select(1e9, abs(a.w - here.w), a.w > 0.0);
    let db = select(1e9, abs(b.w - here.w), b.w > 0.0);
    if (min(da, db) > 0.05 * f32(abs(way.x) + abs(way.y)) + 0.01 * here.w) {
        return vec3<f32>(0.0);
    }
    if (max(da, db) < 2.0 * min(da, db) + 0.01) {
        return a.xyz - b.xyz;
    }
    return select(here.xyz - b.xyz, a.xyz - here.xyz, da < db);
}

fn bubble_hash(c: vec3<i32>) -> f32 {
    var h = bitcast<u32>(c.x) * 0x8da6b343u ^ bitcast<u32>(c.y) * 0xd8163841u ^ bitcast<u32>(c.z) * 0xcb1ab31fu;
    h = (h ^ (h >> 15u)) * 0x2c1b3c6du;
    return f32((h ^ (h >> 13u)) & 0xffffu) / 65535.0;
}

// How bubbly foam is at `q`, 0 to 1: a smooth noise of bubbles.
fn bubbles(q: vec3<f32>) -> f32 {
    let i = vec3<i32>(floor(q));
    let f = fract(q);
    let u = f * f * (3.0 - 2.0 * f);
    var sum = 0.0;
    for (var k = 0; k < 8; k++) {
        let o = vec3<i32>(k & 1, (k >> 1u) & 1, k >> 2u);
        let w = mix(1.0 - u, u, vec3<f32>(o));
        sum += w.x * w.y * w.z * bubble_hash(i + o);
    }
    return sum;
}

struct LiquidOutput {
    @location(0) color: vec4<f32>,
    @builtin(frag_depth) depth: f32,
};

@fragment
fn fs_liquid(@builtin(position) position: vec4<f32>) -> LiquidOutput {
    let size = vec2<f32>(textureDimensions(scene_depth));
    let c = vec2<i32>(position.xy);
    let uv = position.xy / size;
    let found = textureLoad(liquid_surface, c, 0);
    if (found.x == 0.0) {
        discard;
    }
    let thick = textureSampleLevel(liquid_thickness, ibl_sampler, uv, 0.0).xy;
    let air = thick.y / max(thick.x, 1e-4);
    // Broken water is white all through: as much as there's air in it.
    var foam = liquid.body.z * (1.0 - exp(-thick.y * select(85.0, 420.0, liquid.body.w == 0.0))) * smoothstep(0.06, 0.42, air);
    if (liquid.body.w > 0.0) {
        // A thread of broken water is as white as a sheet of it: there's
        // only less of it to hide what's behind.
        foam = max(foam, 0.92 * smoothstep(0.05, 0.3, air));
    }
    var cover = smoothstep(0.0, 0.85, found.y) * (1.0 - exp(-thick.x * select(mix(160.0, 38.0, foam), 1400.0, liquid.body.w == 0.0)));
    if (liquid.body.w == 2.0) {
        // Clear water level with the lake's is the lake's to draw.
        let over = textureLoad(liquid_behind, c, 0).r - found.x;
        // Froth has no skin: it thins out.
        cover = (1.0 - exp(-thick.x * 22.0)) * foam * smoothstep(0.02, 0.14, over) * smoothstep(0.0, 0.85, found.y);
    }
    if (cover < 0.01) {
        discard;
    }
    let here = liquid_point(c, size);
    let world = here.xyz;
    let v = normalize(water.eye.xyz - world);
    // Foam has no edge as sharp as a pixel.
    let apart = select(1, 2, foam > 0.3 || liquid.body.w == 0.0);
    var n = cross(
        liquid_slope(c, here, vec2<i32>(0, apart), size), liquid_slope(c, here, vec2<i32>(apart, 0), size)
    );
    n = select(v, normalize(n), dot(n, n) > 1e-16);
    n = n * select(-1.0, 1.0, dot(n, v) > 0.0);
    n = normalize(n + v * max(0.05 - dot(n, v), 0.0));
    if (liquid.body.w == 0.0) {
        // Where it's torn to drops its slope is noise: rounder there.
        let torn = smoothstep(0.012, 0.05, abs(textureLoad(liquid_front, c, 0).r - found.x));
        n = normalize(mix(n, v, 0.6 * max(torn, 1.0 - smoothstep(0.3, 0.9, found.y))));
    }

    // What's in the way of the light in front of it: a dip between its
    // strands is darker.
    let raw = textureLoad(liquid_front, c, 0).r;
    // In the pool foam lies together, and has no shape of its own.
    let froth = select(0.0, 1.0 - smoothstep(0.3, 1.1, world.y - liquid.body.y), liquid.body.w == 2.0);
    let dip = (1.0 - 0.8 * froth) * clamp((raw - found.x) * 14.0, 0.0, 1.0) * step(0.001, raw)
        * (1.0 - exp(-thick.x * 30.0)) * select(1.0, 0.35, liquid.body.w == 0.0);
    let day = daylight(world, true);
    let haze = apply_haze(vec3<f32>(0.0), world);

    // Through it.
    let k = thickness_of();
    let depth = min(thick.x, 2.0);
    let bent = refract(-v, n, 1.0 / water.absorb.w);
    let far = min(depth * 1.5 + 0.02, 0.6);
    let clip = water.view_proj * vec4<f32>(world + bent * far, 1.0);
    let plain = water.view_proj * vec4<f32>(world - v * far, 1.0);
    var through_uv = uv;
    if (clip.w > 0.0 && plain.w > 0.0) {
        through_uv += (clip.xy / clip.w - plain.xy / plain.w) * vec2<f32>(0.5, -0.5);
    }
    through_uv = clamp(through_uv, 0.5 / size, 1.0 - 0.5 / size);
    if (textureLoad(scene_depth, vec2<i32>(through_uv * size), 0).r < found.x - 0.1) {
        through_uv = uv;
    }
    let behind = textureSampleLevel(scene_color, ibl_sampler, through_uv, 0.0).rgb;
    let light = day.sky + day.sun;
    let clear = max(behind - haze, vec3<f32>(0.0)) * exp(-k * depth)
        + water.scatter.rgb * water.scatter.w * light * (1.0 - exp(-k * depth)) / max(k, vec3<f32>(1e-3));

    // What has a body of its own color shows that, the more of it there is.
    let solid = liquid.body.x * (1.0 - exp(-thick.x / max(liquid.body.y, 1e-5)));

    let roughness = clamp(mix(water.more.x, 0.85, foam), 0.045, 1.0);
    let fresnel = reflectance(dot(n, v), roughness);
    let r = reflect(-v, n);
    // Down there it's more of itself and the ground that it reflects.
    let below = water.scatter.rgb * 0.5 + 0.08;
    let sky = mix(
        select(vec3<f32>(0.0), (day.sky + 0.3 * day.sun) * below, liquid.body.w == 0.0),
        water_environment(normalize(vec3<f32>(r.x, max(r.y, 0.01), r.z)), roughness, world),
        smoothstep(-0.7, 0.15, r.y),
    );

    var lit: VertexOutput;
    lit.clip_position = vec4<f32>(position.xy, 0.0, 1.0);
    lit.world_position = world;
    lit.world_normal = n;
    var s: Surface;
    // Light goes into foam and comes out all round.
    s.n = normalize(mix(n, normalize(n * mix(0.3, 0.1, froth) + v * 0.7 + vec3<f32>(0.0, 0.5, 0.0)), foam * 0.9));
    s.geometric_normal = s.n;
    s.v = v;
    s.roughness = roughness;
    s.metallic = 0.0;
    s.occlusion = 1.0;
    let edge = (water.absorb.w - 1.0) / (water.absorb.w + 1.0);
    see_through_f0 = edge * edge;
    // Foam's bubbles and the gaps between them, as far as they're seen.
    let flat = world * vec3<f32>(1.0, 0.3, 1.0);
    let seen = 1.0 - smoothstep(4.0, 12.0, found.x);
    let fine = bubbles(flat * 9.0) * 0.5 + bubbles(flat * 23.0) * 0.3 + bubbles(flat * 57.0) * 0.2;
    let grain = 1.0 - foam * seen * froth * 0.55 * smoothstep(0.6, 0.32, fine);
    let white = vec3<f32>(0.84, 0.87, 0.88) * grain;
    let albedo = mix(water.scatter.rgb * solid, white, foam);
    let direct = water_lights(lit, s, albedo) * (1.0 - 0.45 * dip);
    // The sun through it from behind, and the sky from all round, less in
    // its dips and under it.
    let up = 0.62 + 0.38 * s.n.y;
    let through = day.sun * (0.30 * exp(-thick.y * 14.0) * smoothstep(0.5, -0.5, dot(mix(n, v, foam), water.sun.xyz)));
    // Light that's been round in it many times has lost the most of the
    // sky's color.
    let sky_light = mix(day.sky, vec3<f32>(dot(day.sky, vec3<f32>(0.25, 0.6, 0.15))), 0.4 * foam);
    let round = sky_light * up * (1.0 - 0.55 * dip);

    // So does what goes into a body of its own color, a little way.
    let body = water.scatter.rgb * solid * (1.0 - foam)
        * (round + day.sun * 0.22 * (1.0 - 0.5 * dip) * select(0.0, 1.0, liquid.body.w == 0.0));

    let bare = (1.0 - foam) * (1.0 - solid);
    let shine = fresnel * (1.0 - foam);
    let own = white * foam * (round + through)
        + body
        + sky * shine + direct;
    let color = apply_haze(own, world) + clear * (bare * (1.0 - fresnel));
    var out: LiquidOutput;
    out.color = vec4<f32>(color * cover, cover);
    let at = water.view_proj * vec4<f32>(world + v * 0.02, 1.0);
    out.depth = clamp(at.z / at.w, 0.0, 1.0);
    return out;
}
