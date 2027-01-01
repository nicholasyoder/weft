// The particles of the see-through pass (ADR-0108), appended to
// see_through.wgsl in the static shader: particle_shader.wgsl's billboards,
// added or blended, soft where they meet the scene, and lit if asked.

struct ParticleFrame {
    view_proj: mat4x4<f32>,
    right: vec4<f32>,
    up: vec4<f32>,
    haze: vec4<f32>,
    haze_origin: vec4<f32>,
};

@group(0) @binding(0)
var<uniform> particle_frame: ParticleFrame;
@group(0) @binding(1)
var sprite: texture_2d<f32>;
@group(0) @binding(2)
var sprite_sampler: sampler;

struct ParticleInput {
    // xyz: world-space center. w: width in metres.
    @location(0) center_size: vec4<f32>,
    // rgb: radiance, or what a lit one reflects. w: 1 with a sprite.
    @location(1) color_textured: vec4<f32>,
    // x: opacity. y: metres it fades over, 0 for none. z: 1 when lit.
    // w: 1 when blended over what's behind, 0 when added to it.
    @location(2) mode: vec4<f32>,
    // xyz: how far it's drawn out, metres in the world. w: 1 for a drop,
    // 0 for a puff (ADR-0110).
    @location(3) streak: vec4<f32>,
};

struct ParticleOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) corner: vec2<f32>,
    @location(1) color: vec3<f32>,
    @location(2) @interpolate(flat) mode: vec4<f32>,
    @location(3) @interpolate(flat) textured: f32,
    @location(4) @interpolate(flat) drop: f32,
};

// The environment's light around direction `n` at `position`: what
// `image_based_lighting` gathers for a surface's diffuse reflection.
fn environment_diffuse(position: vec3<f32>, n: vec3<f32>) -> vec3<f32> {
    let blend = lighting.ibl_b.w;
    var light = irradiance(environment_dir(n)) * lighting.ibl.x * (1.0 - blend);
    if (blend > 0.0) {
        light += irradiance_b(environment_dir_b(n)) * lighting.ibl_b.x * blend;
    }
    if (lighting.ground.w > 0.0) {
        light += lighting.ground.rgb * (0.5 - 0.5 * n.y);
    }
    if (lighting.probe_count.x > 0.0) {
        let probe = gather_probes(position, n, n, lighting.ibl.w);
        light = light * (probe.visibility_diffuse + 1.0 - probe.weight)
            + probe.local_diffuse + lighting.probe_bounce.rgb * probe.bounce_diffuse;
    }
    return light;
}

// What a white puff at `center` scatters toward the eye on its side facing
// `n`. Light wraps around it, as through smoke: half the cosine, squared,
// scaled to scatter as much as a matte surface would. Shadowed at its
// center.
fn puff_light(center: vec3<f32>, n: vec3<f32>) -> vec3<f32> {
    var sum = environment_diffuse(center, n);
    for (var i = 0u; i < lighting.count; i++) {
        let light = lights[i];
        var l = -light.pos_or_dir.xyz;
        var strength = 1.0;
        if (light.pos_or_dir.w > 0.5) {
            let to_light = light.pos_or_dir.xyz - center;
            let dist = max(length(to_light), 0.05);
            l = to_light / dist;
            let falloff = clamp(1.0 - pow(dist / max(light.range.x, 1e-4), 4.0), 0.0, 1.0);
            strength = falloff * falloff / (dist * dist);
            if (light.pos_or_dir.w > 1.5) {
                let cone = clamp(
                    dot(light.spot_dir.xyz, -l) * light.range.y + light.range.z, 0.0, 1.0
                );
                strength *= cone * cone;
            }
        }
        if (strength <= 0.0) {
            continue;
        }
        l = normalize(l);
        if (i32(i) == lighting.shadow_caster_index) {
            strength *= shadow_visibility(center, l, l);
        } else if (light.range.w > 0.5) {
            strength *= local_shadow_visibility(light, center, l, l);
        }
        let wrapped = 0.5 + 0.5 * dot(n, l);
        sum += light.color_intensity.rgb * (
            light.color_intensity.w * strength * wrapped * wrapped * 0.75 / PI
        );
    }
    return sum;
}

@vertex
fn vs_particle(@builtin(vertex_index) index: u32, in: ParticleInput) -> ParticleOutput {
    // particle_shader.wgsl's quad.
    let x = select(-1.0, 1.0, index == 1u || index == 2u || index == 4u);
    let y = select(-1.0, 1.0, index == 2u || index == 4u || index == 5u);
    let center = in.center_size.xyz;
    let side = particle_frame.right.xyz * x + particle_frame.up.xyz * y;
    var color = in.color_textured.rgb;
    if (in.mode.z > 0.5) {
        // A ball's side facing the corner, and the eye.
        let n = normalize(side * 0.8 - lighting.shadow_forward.xyz);
        color *= puff_light(center, n);
    }
    if (in.mode.w > 0.5) {
        color = apply_haze(color, center);
    } else if (HAZE) {
        color *= haze_transmittance(lighting.haze, lighting.haze_origin.xyz, center);
    }
    var corner = side * (0.5 * in.center_size.w);
    // Drawn out along its way across the view, a shutter's streak.
    let right = particle_frame.right.xyz;
    let up = particle_frame.up.xyz;
    let across = vec2<f32>(dot(in.streak.xyz, right), dot(in.streak.xyz, up));
    let streak = length(across);
    if (streak > 1e-6) {
        let along = (right * across.x + up * across.y) / streak;
        let aside = (up * across.x - right * across.y) / streak;
        corner = along * (x * 0.5 * (in.center_size.w + streak))
            + aside * (y * 0.5 * in.center_size.w);
    }
    var out: ParticleOutput;
    out.position = particle_frame.view_proj * vec4<f32>(center + corner, 1.0);
    out.corner = vec2<f32>(x, y);
    out.color = color;
    out.mode = in.mode;
    out.textured = in.color_textured.w;
    out.drop = in.streak.w;
    return out;
}

@fragment
fn fs_particle(in: ParticleOutput) -> @location(0) vec4<f32> {
    let uv = vec2<f32>(0.5 + 0.5 * in.corner.x, 0.5 - 0.5 * in.corner.y);
    let texel = textureSample(sprite, sprite_sampler, uv);
    let soft = max(1.0 - dot(in.corner, in.corner), 0.0);
    let textured = in.textured > 0.5;
    var cover = select(soft * soft, texel.a, textured) * in.mode.x;
    if (in.drop > 0.5) {
        cover = smoothstep(0.0, 0.5, soft) * in.mode.x;
    }
    if (in.mode.y > 0.0) {
        // `position.w` is one over the depth along the view direction.
        let here = 1.0 / in.position.w;
        let behind = textureLoad(scene_depth, vec2<i32>(in.position.xy), 0).r;
        cover *= clamp((behind - here) / in.mode.y, 0.0, 1.0)
            * clamp(here / in.mode.y, 0.0, 1.0);
    }
    let color = in.color * select(vec3<f32>(1.0), texel.rgb, textured);
    return vec4<f32>(color * cover, cover * in.mode.w);
}
