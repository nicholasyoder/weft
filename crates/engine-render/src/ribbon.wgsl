// ---------------------------------------------------------------------------
// ribbon.wgsl — strips through where something has been (ADR-0114), drawn
// by gpu/ribbons.rs in the see-through pass. Appended after
// see_through_particles.wgsl, whose frame and light they share.
// ---------------------------------------------------------------------------

struct RibbonInput {
    // xyz: in the world. w: opacity.
    @location(0) position_opacity: vec4<f32>,
    // rgb: linear. w: 1 when lit.
    @location(1) color_lit: vec4<f32>,
    // x: from -1 at one edge to 1 at the other. y: along it, in tiles.
    // z: its width in tiles. w: metres it fades over.
    @location(2) uv: vec4<f32>,
    // xyz: out of its broad side. w: the pattern, and 8 more when it covers
    // what's behind it, and 16 when it lies on water.
    @location(3) normal_mode: vec4<f32>,
};

struct RibbonOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) color: vec3<f32>,
    @location(1) opacity: f32,
    @location(2) uv: vec3<f32>,
    @location(3) @interpolate(flat) soft: f32,
    @location(4) @interpolate(flat) mode: u32,
};

// How far toward the eye a strip on water is tested for depth, metres: the
// ripples it lies on go over it otherwise.
const ON_WATER_BIAS: f32 = 0.3;

@vertex
fn vs_ribbon(in: RibbonInput) -> RibbonOutput {
    let p = in.position_opacity.xyz;
    let mode = u32(in.normal_mode.w + 0.5);
    var color = in.color_lit.rgb;
    if (in.color_lit.w > 0.5) {
        color *= puff_light(p, in.normal_mode.xyz);
    }
    if ((mode & 8u) != 0u) {
        color = apply_haze(color, p);
    } else if (HAZE) {
        color *= haze_transmittance(lighting.haze, lighting.haze_origin.xyz, p);
    }
    var out: RibbonOutput;
    out.position = particle_frame.view_proj * vec4<f32>(p, 1.0);
    if ((mode & 16u) != 0u) {
        let eye = lighting.shadow_camera.xyz;
        let way = eye - p;
        let nearer = p + way * min(ON_WATER_BIAS / max(length(way), 1e-3), 0.5);
        let clip = particle_frame.view_proj * vec4<f32>(nearer, 1.0);
        out.position.z = clip.z / clip.w * out.position.w;
    }
    out.color = color;
    out.opacity = in.position_opacity.w;
    out.uv = in.uv.xyz;
    out.soft = in.uv.w;
    out.mode = mode;
    return out;
}

@fragment
fn fs_ribbon(in: RibbonOutput) -> @location(0) vec4<f32> {
    let a = abs(in.uv.x);
    let q = vec2<f32>(in.uv.x * in.uv.z * 0.5, in.uv.y);
    let pixel = length(fwidth(q));
    let rim = max(1.0 - a * a, 0.0);
    var cover = rim;
    let pattern = in.mode & 7u;
    if (pattern == 1u) {
        let n = decal_noise(q * vec2<f32>(7.0, 0.9), 81u) * 0.6 + decal_noise(q * vec2<f32>(19.0, 2.1), 82u) * 0.4;
        cover = rim * mix(0.5, smoothstep(-0.25, 0.55, n), 1.0 - smoothstep(0.05, 0.2, pixel));
    } else if (pattern >= 2u) {
        let push = vec2<f32>(decal_noise(q * 2.1, 83u), decal_noise(q * 2.1 + 5.0, 84u)) * 0.3;
        let big = 1.0 - abs(decal_noise(q * 3.4 + push, 85u));
        let small = 1.0 - abs(decal_noise(q * 9.5 + push * 2.0, 86u));
        let fine = 1.0 - abs(decal_noise(q * 25.0, 87u));
        let lace = mix(0.5, clamp((big * 0.5 + small * 0.32 + fine * 0.18 - 0.42) / 0.5, 0.0, 1.0),
            1.0 - smoothstep(0.03, 0.15, pixel));
        var amount = rim;
        if (pattern == 3u) {
            // Along both edges, and a little between.
            let edge = (a - 0.74) / 0.2;
            amount = max(exp(-edge * edge), 0.35 * rim) * smoothstep(1.0, 0.9, a);
        }
        // As it goes it breaks up rather than only thinning.
        let here = amount * in.opacity;
        cover = smoothstep(1.0 - here, 1.35 - here, lace) * smoothstep(0.0, 0.2, here)
            / max(in.opacity, 1e-3);
    }
    cover = clamp(cover * in.opacity, 0.0, 1.0);
    if (in.soft > 0.0) {
        let here = 1.0 / in.position.w;
        let behind = textureLoad(scene_depth, vec2<i32>(in.position.xy), 0).r;
        cover *= clamp((behind - here) / in.soft, 0.0, 1.0) * clamp(here / in.soft, 0.0, 1.0);
    }
    return vec4<f32>(in.color * cover, cover * f32((in.mode >> 3u) & 1u));
}
