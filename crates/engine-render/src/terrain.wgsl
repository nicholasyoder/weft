// ---------------------------------------------------------------------------
// terrain.wgsl — heightmap terrain (ADR-0070). gpu.rs appends it to
// draw_bindings.wgsl, shader.wgsl and pbr_fragment.wgsl in a module of its
// own, so it lights exactly as a mesh does (`direct_light`,
// `image_based_lighting`, the probes and shadows) from a surface of its own:
// the heightmap's normal, and its layers blended by their masks and heights.
//
// Group 1 is the terrain's: bindings 0-5 are the plain material slots, all
// no-ops (pbr_fragment's `direct_light` reads `t_emissive`), then the
// layers' texture arrays, the masks, the heightmap's normals and the
// terrain's numbers.
// ---------------------------------------------------------------------------

struct TerrainLayer {
    // rgb: the tint, linear. w: the metres one repeat covers.
    color_tile: vec4<f32>,
    // x: the roughness factor. y: normal_scale. z: height_blend. w: unused.
    surface: vec4<f32>,
};

struct TerrainParams {
    layers: array<TerrainLayer, 8>,
    // xy: the size in metres along x and z. z: how many layers. w:
    // macro_variation.
    extent: vec4<f32>,
    // xy: the normals texture's texels along x and z, laid corner to
    // corner like the heightmap's samples: one per sample, or fewer where
    // a side has more samples than a texture can hold.
    grid: vec4<f32>,
};

// One slice per layer, all the same size: base color (sRGB); the normal
// map with the layer's height in alpha; occlusion, roughness, metallic.
@group(1) @binding(6)
var t_layer_color: texture_2d_array<f32>;
@group(1) @binding(7)
var t_layer_normal: texture_2d_array<f32>;
@group(1) @binding(8)
var t_layer_arm: texture_2d_array<f32>;
// Layer i's mask in slice i - 1 (R), stretched over the terrain.
@group(1) @binding(9)
var t_masks: texture_2d_array<f32>;
// The heightmap's smooth normal at each sample, in the terrain's space.
@group(1) @binding(10)
var t_terrain_normal: texture_2d<f32>;
@group(1) @binding(11)
var s_clamp: sampler;
@group(1) @binding(12)
var<uniform> terrain: TerrainParams;

// A chunk's vertex: as `vs_main`, but the UV is the terrain's own (0 to 1
// across it), the normal its up axis and the tangent its x axis in the
// world, which the fragment stage turns the heightmap's normals by.
@vertex
fn vs_terrain(in: VertexInput) -> VertexOutput {
    var out: VertexOutput;
    let model = instance_model(in.instance);
    let world_pos = model * vec4<f32>(in.position, 1.0);
    out.clip_position = view.view_proj * world_pos;
    out.world_normal = (model * vec4<f32>(0.0, 1.0, 0.0, 0.0)).xyz;
    out.uv = in.uv;
    out.world_position = world_pos.xyz;
    out.world_tangent = vec4<f32>((model * vec4<f32>(1.0, 0.0, 0.0, 0.0)).xyz, 1.0);
    out.fade = instance_fade(in.instance);
    return out;
}

// A number from 0 to 1 for each integer lattice point: fixed integer
// arithmetic, the same on every driver.
fn lattice_hash(p: vec2<f32>) -> f32 {
    let q = bitcast<vec2<u32>>(vec2<i32>(p));
    var h = q.x * 0x8da6b343u + q.y * 0xd8163841u + 0x2c1b3c6du;
    h = (h ^ (h >> 16u)) * 0x7feb352du;
    h = (h ^ (h >> 15u)) * 0x846ca68bu;
    h = h ^ (h >> 16u);
    return f32(h & 0xffffffu) / 16777215.0;
}

// Smooth value noise, 0 to 1, one lattice cell per unit.
fn value_noise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = p - i;
    let s = f * f * (3.0 - 2.0 * f);
    let a = lattice_hash(i);
    let b = lattice_hash(i + vec2<f32>(1.0, 0.0));
    let c = lattice_hash(i + vec2<f32>(0.0, 1.0));
    let d = lattice_hash(i + vec2<f32>(1.0, 1.0));
    return mix(mix(a, b, s.x), mix(c, d, s.x), s.y);
}

fn luma(c: vec3<f32>) -> f32 {
    return dot(c, vec3<f32>(0.2126, 0.7152, 0.0722));
}

// The anti-tiling sample's place: the layer's UV scaled down and turned,
// so its repeats never line up with the first sample's.
fn far_uv(uv: vec2<f32>) -> vec2<f32> {
    let c = 0.8253356;
    let s = 0.5646425;
    let p = uv * 0.29;
    return vec2<f32>(c * p.x - s * p.y, s * p.x + c * p.y);
}

struct LayerSample {
    color: vec3<f32>,
    // The normal map's tangent-space xy, scaled by normal_scale.
    normal: vec2<f32>,
    height: f32,
    // Occlusion, roughness (times the layer's factor), metallic.
    arm: vec3<f32>,
};

// Layer `i` at `p` metres from the terrain's first corner. `dx`, `dy` are
// p's screen derivatives, taken where control flow was uniform, so a
// layer can be skipped where its mask is 0.
fn sample_layer(i: u32, p: vec2<f32>, dx: vec2<f32>, dy: vec2<f32>) -> LayerSample {
    let layer = terrain.layers[i];
    let inv = 1.0 / layer.color_tile.w;
    let uv = p * inv;
    let gx = dx * inv;
    let gy = dy * inv;
    let near = textureSampleGrad(t_layer_color, s_color, uv, i, gx, gy).rgb;
    // Anti-tiling: the same texture far larger and turned, as a brightness
    // relative to the texture's mean (its last mip), so the repeats drift.
    let far = textureSampleGrad(
        t_layer_color, s_color, far_uv(uv) + vec2<f32>(0.37, 0.71), i, far_uv(gx), far_uv(gy)
    ).rgb;
    let mean = textureSampleLevel(t_layer_color, s_color, uv, i, 16.0).rgb;
    let drift = clamp(luma(far) / max(luma(mean), 1e-3), 0.5, 1.5);
    var out: LayerSample;
    out.color = near * mix(1.0, drift, terrain.extent.w) * layer.color_tile.rgb;
    let n = textureSampleGrad(t_layer_normal, s_color, uv, i, gx, gy);
    out.normal = (n.xy * 2.0 - vec2<f32>(1.0)) * layer.surface.y;
    out.height = n.a;
    let arm = textureSampleGrad(t_layer_arm, s_color, uv, i, gx, gy).rgb;
    out.arm = vec3<f32>(arm.r, arm.g * layer.surface.x, arm.b);
    return out;
}

struct TerrainSurface {
    albedo: vec3<f32>,
    s: Surface,
};

// The terrain's surface at `in`: the bottom layer, then each later one
// laid over what's below where its mask says, its edge decided by height
// (`height_blend`): where the mask is partial, the higher surface shows.
// Then the macro variation, a slow brightness and warmth drift over tens of
// metres.
fn terrain_surface(in: VertexOutput) -> TerrainSurface {
    let p = in.uv * terrain.extent.xy;
    let dx = dpdx(p);
    let dy = dpdy(p);
    let duv_x = dpdx(in.uv);
    let duv_y = dpdy(in.uv);

    // The terrain's axes in the world.
    let ax = normalize(in.world_tangent.xyz);
    let ay = normalize(in.world_normal);
    let az = cross(ax, ay);
    // The heightmap's normal, its texels' centres at the corners.
    let grid = terrain.grid.xy;
    let nuv = (in.uv * (grid - vec2<f32>(1.0)) + vec2<f32>(0.5)) / grid;
    let nl = textureSample(t_terrain_normal, s_clamp, nuv).xyz;
    let geometric = normalize(ax * nl.x + ay * nl.y + az * nl.z);

    var acc = sample_layer(0u, p, dx, dy);
    var height = acc.height;
    let count = u32(terrain.extent.z);
    for (var i = 1u; i < count; i++) {
        let m = textureSampleGrad(t_masks, s_clamp, in.uv, i - 1u, duv_x, duv_y).r;
        if (m <= 0.0) {
            continue;
        }
        let l = sample_layer(i, p, dx, dy);
        // Where the layer stands above what's below (e > 0.5), it shows
        // before its mask is whole; where it sits lower, after.
        let k = 8.0 * terrain.layers[i].surface.z;
        let e = (l.height - height + 1.0) * 0.5;
        let w = smoothstep(0.0, 1.0, m * (1.0 + k) - k * (1.0 - e));
        acc.color = mix(acc.color, l.color, w);
        acc.normal = mix(acc.normal, l.normal, w);
        acc.arm = mix(acc.arm, l.arm, w);
        height = mix(height, l.height, w);
    }

    // Macro variation: two octaves of value noise, 23 m and 61 m across.
    let v = terrain.extent.w;
    let n1 = value_noise(p / 23.0 + vec2<f32>(17.0, 5.0));
    let n2 = value_noise(p / 61.0 + vec2<f32>(3.0, 41.0));
    let brightness = 1.0 + v * ((n1 * 0.6 + n2 * 0.4) - 0.5) * 1.2;
    let warm = mix(vec3<f32>(0.92, 1.0, 1.06), vec3<f32>(1.08, 1.0, 0.88), n2);
    let albedo = acc.color * brightness * mix(vec3<f32>(1.0), warm, v);

    // The layers' normal maps on the heightmap's surface: u along the
    // terrain's x, v along its z.
    let t = normalize(ax - geometric * dot(geometric, ax));
    let b = cross(t, geometric);
    let tn = normalize(vec3<f32>(acc.normal, 1.0));

    var out: TerrainSurface;
    out.albedo = clamp(albedo, vec3<f32>(0.0), vec3<f32>(1.0));
    out.s.n = normalize(t * tn.x + b * tn.y + geometric * tn.z);
    out.s.geometric_normal = geometric;
    out.s.v = normalize(view.camera_pos.xyz - in.world_position);
    out.s.roughness = clamp(acc.arm.g, 0.045, 1.0);
    out.s.metallic = clamp(acc.arm.b, 0.0, 1.0);
    out.s.occlusion = acc.arm.r;
    return out;
}

// The lit terrain, as `shade` lights a mesh, its occlusion at full
// strength.
fn terrain_shade(in: VertexOutput) -> vec3<f32> {
    var ts = terrain_surface(in);
    if (DECALS) {
        // A whole variable: naga can't pass a pointer into one.
        var s = ts.s;
        ts.albedo = wetted(in, &s, ts.albedo);
        ts.s = s;
    }
    let radiance = direct_light(in, ts.s, ts.albedo);
    let ambient = image_based_lighting(
        ts.s.n,
        ts.s.geometric_normal,
        ts.s.v,
        in.world_position,
        ts.albedo,
        ts.s.roughness,
        ts.s.metallic,
        ts.s.occlusion,
        1.0,
    );
    if (AMBIENT_OCCLUSION) {
        indirect = ambient;
    }
    return ambient + radiance;
}

@fragment
fn fs_terrain(in: VertexOutput) -> SurfaceOutput {
    var out: SurfaceOutput;
    out.color = vec4<f32>(apply_haze(terrain_shade(in), in.world_position), 1.0);
    out.indirect = vec4<f32>(indirect, 1.0);
    return out;
}

// A chunk's level crossfading with its neighbour (ADR-0068).
@fragment
fn fs_terrain_faded(in: VertexOutput) -> CutoutOutput {
    let mask = fade_mask(in.fade, in.clip_position.xy, u32(view.camera_pos.w));
    var out: CutoutOutput;
    out.color = vec4<f32>(apply_haze(terrain_shade(in), in.world_position), 1.0);
    out.indirect = vec4<f32>(indirect, 1.0);
    out.mask = mask;
    if (mask == 0u) {
        discard;
    }
    return out;
}

// A light probe's capture (ADR-0054), as `shade_capture`.
@fragment
fn fs_capture_terrain(in: VertexOutput) -> CaptureOutput {
    let ts = terrain_surface(in);
    let s = ts.s;
    let radiance = direct_light(in, s, ts.albedo);
    var probe: ProbeLight;
    if (lighting.probe_count.x > 0.0) {
        let specular_dir = specular_direction(s.n, s.v, s.roughness);
        probe = gather_probes(
            in.world_position, s.n, specular_dir, s.roughness * lighting.ibl.w
        );
    }
    let open = 1.0 - probe.weight;
    let local = ibl_apply(
        s.n, s.geometric_normal, s.v, ts.albedo, s.roughness, s.metallic, s.occlusion, 1.0,
        probe.local_specular, probe.local_diffuse,
    );
    let bounce = ibl_apply(
        s.n, s.geometric_normal, s.v, ts.albedo, s.roughness, s.metallic, s.occlusion, 1.0,
        vec3<f32>(probe.visibility_specular + open) + probe.bounce_specular,
        vec3<f32>(probe.visibility_diffuse + open) + probe.bounce_diffuse,
    );
    var out: CaptureOutput;
    out.local = vec4<f32>(radiance + local, 1.0);
    out.bounce = vec4<f32>(bounce, 1.0);
    return out;
}
