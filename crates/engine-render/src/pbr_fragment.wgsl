
// ---------------------------------------------------------------------------
// pbr_fragment.wgsl — the fragment stage shared by shader.wgsl and
// skinned_shader.wgsl (gpu.rs concatenates it onto each). It uses bindings
// that each of those files declares: `u` (group 0), the material textures
// (group 1), and the lighting group (`lighting`, `lights`, the shadow map,
// and the IBL textures), whose group index differs between the two.
// ---------------------------------------------------------------------------

struct VertexOutput {
    // Invariant: the depth prepass and the main pass compute the same
    // depth from the same vertex stage, which their `Equal` test needs
    // (ADR-0085).
    @builtin(position) @invariant clip_position: vec4<f32>,
    @location(0) world_normal: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) world_position: vec3<f32>,
    // xyz tangent direction, w handedness — passed through unchanged, see
    // `fs_main`'s TBN construction.
    @location(3) world_tangent: vec4<f32>,
    // The instance's fade code (ADR-0068, `instance_fade`): read only by
    // the `_faded` entry points.
    @location(4) @interpolate(flat) fade: u32,
};

// The material's UV transform (ADR-0028, ADR-0049), used by both vertex
// stages: scale, then rotate counter-clockwise by `uv_rotation`, then
// offset, which is KHR_texture_transform's order. Unrotated
// (`u.uv_rotation.xy` exactly (1, 0)) it's the plain scale-and-offset of
// ADR-0028, the same arithmetic as before rotation existed.
fn material_uv(uv: vec2<f32>) -> vec2<f32> {
    let r = u.uv_rotation.xy;
    if (r.x == 1.0 && r.y == 0.0) {
        return uv * u.uv_transform.xy + u.uv_transform.zw;
    }
    let scaled = uv * u.uv_transform.xy;
    return vec2<f32>(r.x * scaled.x + r.y * scaled.y, r.x * scaled.y - r.y * scaled.x)
        + u.uv_transform.zw;
}

// The sun's shadow in cascade `i` at `world_position` (ADR-0033, ADR-0052):
// a 3×3 grid of hardware 2×2 bilinear comparison taps, one texel apart,
// averaged with equal weights. That's a fixed 4×4-texel footprint whose
// response to a hard occluder edge is a smooth (piecewise-quadratic) ramp
// about 4 texels wide, instead of the single tap's one-texel staircase.
// Fixed offsets, no per-pixel rotation or noise, so every driver evaluates
// the same taps. The biases are in the cascade's own texels: the receiver
// moves `params.y` texels along its geometric normal times sin θ (ADR-0033)
// and `params.z` texels toward the light, which lowers its reference depth
// without moving its texel (an orthographic view's texel is the same size
// at every depth, ADR-0052).
fn cascade_visibility(
    i: u32,
    world_position: vec3<f32>,
    geometric_normal: vec3<f32>,
    l: vec3<f32>,
) -> f32 {
    let cascade = lighting.cascades[i];
    let texel_world = cascade.params.x;
    let cos_theta = clamp(dot(geometric_normal, l), 0.0, 1.0);
    let sin_theta = sqrt(1.0 - cos_theta * cos_theta);
    let biased = world_position
        + geometric_normal * (texel_world * cascade.params.y * sin_theta)
        + l * (texel_world * cascade.params.z);
    let clip = cascade.view_proj * vec4<f32>(biased, 1.0);
    let uv = clip.xy * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5);
    // Each cascade holds its slice of the view with a guard band to spare
    // (`SHADOW_CASCADE_GUARD_TEXELS` in gpu.rs), so this is only a safety
    // net: past the map, nothing was rendered that could shadow it.
    if any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0)) || clip.z > 1.0 {
        return 1.0;
    }
    let texel = 1.0 / vec2<f32>(textureDimensions(shadow_map));
    var sum = 0.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            sum += textureSampleCompareLevel(
                shadow_map,
                shadow_sampler,
                uv + vec2<f32>(f32(x), f32(y)) * texel,
                i32(i),
                clip.z,
            );
        }
    }
    return sum / 9.0;
}

// Visibility of the sun at `world_position` (ADR-0052): the receiver's view
// depth picks the first cascade whose slice reaches it. Over the last tenth
// of a slice the cascade blends linearly into the next one, which is fitted
// to cover that band too, so the step in texel size (and penumbra width)
// between cascades is a gradient, not a seam; the last cascade fades to
// unshadowed instead, so the shadows end softly at `Camera.shadow_distance`.
fn shadow_visibility(world_position: vec3<f32>, geometric_normal: vec3<f32>, l: vec3<f32>) -> f32 {
    let depth = dot(world_position - lighting.shadow_camera.xyz, lighting.shadow_forward.xyz);
    var i = 0u;
    while i < 3u && depth > lighting.cascades[i].params.w {
        i++;
    }
    let far = lighting.cascades[i].params.w;
    if depth > far {
        return 1.0;
    }
    let visibility = cascade_visibility(i, world_position, geometric_normal, l);
    let start = lighting.cascade_blend[i];
    if depth <= start {
        return visibility;
    }
    let t = (depth - start) / max(far - start, 1e-6);
    var next = 1.0;
    if i < 3u {
        next = cascade_visibility(i + 1u, world_position, geometric_normal, l);
    }
    return mix(visibility, next, t);
}

// Visibility of a local (spot or point) light at `world_position`
// (ADR-0051), for a light whose `range.w` names a shadow slot. A spot with
// a face mask of 0 has one perspective view down its axis. Otherwise the
// light has cube faces: the receiver's face is its direction's major
// axis, and its view is the slot plus the faces before it in the mask. A
// face the mask leaves out is one the light's cone never reaches, so the
// receiver gets no light from it anyway. The same 3×3 PCF kernel as the
// sun's, inside the view's own layer; each view is rendered a few texels
// wider than it's used (`LOCAL_SHADOW_GUARD_TEXELS` in gpu.rs), so the
// offset kernel never reads past a cube face's edge.
fn local_shadow_visibility(
    light: GpuLight,
    world_position: vec3<f32>,
    geometric_normal: vec3<f32>,
    l: vec3<f32>,
) -> f32 {
    var view = u32(light.range.w) - 1u;
    let mask = u32(light.spot_dir.w);
    let to_receiver = world_position - light.pos_or_dir.xyz;
    var depth: f32;
    if mask == 0u {
        depth = dot(to_receiver, light.spot_dir.xyz);
    } else {
        let a = abs(to_receiver);
        var face: u32;
        if a.x >= a.y && a.x >= a.z {
            face = select(1u, 0u, to_receiver.x > 0.0);
            depth = a.x;
        } else if a.y >= a.z {
            face = select(3u, 2u, to_receiver.y > 0.0);
            depth = a.y;
        } else {
            face = select(5u, 4u, to_receiver.z > 0.0);
            depth = a.z;
        }
        if (mask & (1u << face)) == 0u {
            return 1.0;
        }
        view += countOneBits(mask & ((1u << face) - 1u));
    }
    let shadow_view = shadow_views[view];
    let texel_world = max(depth, 0.0) * shadow_view.params.x;
    let cos_theta = clamp(dot(geometric_normal, l), 0.0, 1.0);
    let sin_theta = sqrt(1.0 - cos_theta * cos_theta);
    // The biases (`params.yz`, in texels at this depth, ADR-0051): the
    // normal offset as the sun's (ADR-0033), times sin θ, and a depth bias
    // along the receiver's own ray toward the light, which leaves its
    // texel where it was and only lowers its reference depth.
    let biased = world_position
        + geometric_normal * (texel_world * shadow_view.params.y * sin_theta)
        + l * (texel_world * shadow_view.params.z);
    let clip = shadow_view.view_proj * vec4<f32>(biased, 1.0);
    if clip.w <= 0.0 {
        return 1.0;
    }
    let ndc = clip.xyz / clip.w;
    let uv = ndc.xy * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5);
    // Outside the view (past a spot's cone, beyond the range) nothing was
    // rendered that could shadow it.
    if any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0)) || ndc.z > 1.0 {
        return 1.0;
    }
    let texel = 1.0 / vec2<f32>(textureDimensions(local_shadow_maps));
    var sum = 0.0;
    for (var y = -1; y <= 1; y++) {
        for (var x = -1; x <= 1; x++) {
            sum += textureSampleCompareLevel(
                local_shadow_maps,
                shadow_sampler,
                uv + vec2<f32>(f32(x), f32(y)) * texel,
                i32(view),
                ndc.z,
            );
        }
    }
    return sum / 9.0;
}

const PI: f32 = 3.14159265359;

// GGX/Trowbridge-Reitz normal distribution.
fn distribution_ggx(n_dot_h: f32, roughness: f32) -> f32 {
    let a = roughness * roughness;
    let a2 = a * a;
    let d = n_dot_h * n_dot_h * (a2 - 1.0) + 1.0;
    return a2 / max(PI * d * d, 1e-6);
}

// Smith geometry/visibility term (Schlick-GGX approximation), combined for
// both the view and light directions in one call.
fn geometry_smith(n_dot_v: f32, n_dot_l: f32, roughness: f32) -> f32 {
    let r = roughness + 1.0;
    let k = (r * r) / 8.0;
    let ggx_v = n_dot_v / (n_dot_v * (1.0 - k) + k);
    let ggx_l = n_dot_l / (n_dot_l * (1.0 - k) + k);
    return ggx_v * ggx_l;
}

// Schlick's approximation of the Fresnel term.
fn fresnel_schlick(cos_theta: f32, f0: vec3<f32>) -> vec3<f32> {
    return f0 + (vec3<f32>(1.0) - f0) * pow(clamp(1.0 - cos_theta, 0.0, 1.0), 5.0);
}

// Whether this pipeline draws a see-through surface (ADR-0107), whose
// reflectance follows its index of refraction; see_through.wgsl sets it
// before shading, as does a fluid's film (ADR-0109). Every other surface
// is glTF's dielectric, 4% face on.
override SEE_THROUGH: bool = false;
var<private> see_through_f0: f32 = 0.04;

fn dielectric_f0() -> vec3<f32> {
    if (SEE_THROUGH || DECALS) {
        return vec3<f32>(see_through_f0);
    }
    return vec3<f32>(0.04);
}

// Cook-Torrance metallic-roughness BRDF for one light, returning its
// contribution to outgoing radiance (not yet including the light's own
// color/intensity, which the caller multiplies in).
fn shade_light(
    n: vec3<f32>,
    v: vec3<f32>,
    l: vec3<f32>,
    albedo: vec3<f32>,
    roughness: f32,
    metallic: f32,
) -> vec3<f32> {
    let n_dot_l = max(dot(n, l), 0.0);
    if n_dot_l <= 0.0 {
        return vec3<f32>(0.0);
    }
    let h = normalize(v + l);
    let n_dot_v = max(dot(n, v), 1e-4);
    let n_dot_h = max(dot(n, h), 0.0);
    let v_dot_h = max(dot(v, h), 0.0);

    let f0 = mix(dielectric_f0(), albedo, metallic);
    let d = distribution_ggx(n_dot_h, roughness);
    let g = geometry_smith(n_dot_v, n_dot_l, roughness);
    let f = fresnel_schlick(v_dot_h, f0);

    let specular = (d * g * f) / max(4.0 * n_dot_v * n_dot_l, 1e-4);
    let k_diffuse = (vec3<f32>(1.0) - f) * (1.0 - metallic);
    let diffuse = k_diffuse * albedo / PI;

    return (diffuse + specular) * n_dot_l;
}

// A world direction in the environment map's own frame: the map turned by
// `map_rotation` around +Y means looking it up at R_y(-theta) * dir (the
// same convention as sky_shader.wgsl).
fn environment_dir(dir: vec3<f32>) -> vec3<f32> {
    let c = lighting.ibl.y;
    let s = lighting.ibl.z;
    return vec3<f32>(c * dir.x - s * dir.z, dir.y, s * dir.x + c * dir.z);
}

// The same for the crossfade's second map, `map_b` (ADR-0040), which has
// its own rotation.
fn environment_dir_b(dir: vec3<f32>) -> vec3<f32> {
    let c = lighting.ibl_b.y;
    let s = lighting.ibl_b.z;
    return vec3<f32>(c * dir.x - s * dir.z, dir.y, s * dir.x + c * dir.z);
}

// Cosine-weighted average radiance around normal `n` (irradiance / pi),
// from the environment's order-2 spherical harmonics. Clamped at zero:
// three bands can ring slightly negative opposite a very bright source.
fn irradiance(n: vec3<f32>) -> vec3<f32> {
    return sh_irradiance(lighting.irradiance_sh, n);
}

// `map_b`'s irradiance (ADR-0040).
fn irradiance_b(n: vec3<f32>) -> vec3<f32> {
    return sh_irradiance(lighting.irradiance_sh_b, n);
}

fn sh_irradiance(sh: array<vec4<f32>, 9>, n: vec3<f32>) -> vec3<f32> {
    let e = sh[0].rgb
        + sh[1].rgb * n.y + sh[2].rgb * n.z + sh[3].rgb * n.x
        + sh[4].rgb * (n.x * n.y) + sh[5].rgb * (n.y * n.z)
        + sh[6].rgb * (3.0 * n.z * n.z - 1.0)
        + sh[7].rgb * (n.x * n.z) + sh[8].rgb * (n.x * n.x - n.y * n.y);
    return max(e, vec3<f32>(0.0));
}

// Entries per prefiltered level in `lighting.ground_lobe` (ibl.rs's
// GROUND_LOBE_ENTRIES).
const GROUND_LOBE_ENTRIES: u32 = 64u;

fn ground_lobe_entry(level: u32, k: u32) -> f32 {
    let i = level * GROUND_LOBE_ENTRIES + k;
    return lighting.ground_lobe[i / 4u][i % 4u];
}

// How much of the prefiltered lobe around a direction of height `y`, at
// mip `lod`, falls below the horizon (ADR-0045): what the specular cube
// would hold there for a ground of radiance 1 and no sky. Entry k sits at
// s = 2k / (N - 1) - 1 with y = sign(s) s², so it's linear in s within a
// level and linear across levels, like the cube's trilinear lookup.
fn ground_lobe(y: f32, lod: f32) -> f32 {
    let s = sign(y) * sqrt(abs(y));
    let last = f32(GROUND_LOBE_ENTRIES - 1u);
    let x = clamp((s * 0.5 + 0.5) * last, 0.0, last);
    let k0 = u32(floor(x));
    let k1 = min(k0 + 1u, GROUND_LOBE_ENTRIES - 1u);
    let fx = x - f32(k0);
    let top = u32(lighting.ibl.w);
    let l = clamp(lod, 0.0, lighting.ibl.w);
    let l0 = u32(floor(l));
    let l1 = min(l0 + 1u, top);
    let fl = l - f32(l0);
    let a = mix(ground_lobe_entry(l0, k0), ground_lobe_entry(l0, k1), fx);
    let b = mix(ground_lobe_entry(l1, k0), ground_lobe_entry(l1, k1), fx);
    return mix(a, b, fl);
}

// The direction a GGX lobe's reflection is looked up in: the mirror
// direction, leaning toward the normal as roughness grows (Frostbite's
// dominant direction).
fn specular_direction(n: vec3<f32>, v: vec3<f32>, roughness: f32) -> vec3<f32> {
    let r = reflect(-v, n);
    let a = roughness * roughness;
    let lean = (1.0 - a) * (sqrt(1.0 - a) + a);
    return normalize(mix(n, r, lean));
}

// The bare polynomial of 9 folded SH coefficients at `n`, all four lanes,
// unclamped.
fn sh_eval4(sh: array<vec4<f32>, 9>, n: vec3<f32>) -> vec4<f32> {
    return sh[0]
        + sh[1] * n.y + sh[2] * n.z + sh[3] * n.x
        + sh[4] * (n.x * n.y) + sh[5] * (n.y * n.z)
        + sh[6] * (3.0 * n.z * n.z - 1.0)
        + sh[7] * (n.x * n.z) + sh[8] * (n.x * n.x - n.y * n.y);
}

// What the light probes give a point (ADR-0054), each sum weighted by the
// probes' influence there: their sky visibility, local light and bounce,
// prefiltered (looked up toward `specular_dir`, box-projected) and as
// irradiance around `n`. `weight` is their total, at most 1; the rest is
// the environment's.
struct ProbeLight {
    weight: f32,
    visibility_specular: f32,
    visibility_diffuse: f32,
    local_specular: vec3<f32>,
    local_diffuse: vec3<f32>,
    bounce_specular: vec3<f32>,
    bounce_diffuse: vec3<f32>,
};

// A probe's influence at `position`: 0 on or outside its box, and inside
// it rising linearly to 1 over each axis's blend distance from that
// axis's faces (at once, along an axis with none); the least of the three.
fn probe_weight(p: GpuProbe, position: vec3<f32>) -> f32 {
    let inside = min(position - p.box_min.xyz, p.box_max.xyz - position);
    if (min(inside.x, min(inside.y, inside.z)) <= 0.0) {
        return 0.0;
    }
    let blend = p.blend.xyz;
    let ramp = select(
        vec3<f32>(1.0),
        min(inside / max(blend, vec3<f32>(1e-6)), vec3<f32>(1.0)),
        blend > vec3<f32>(0.0),
    );
    return min(ramp.x, min(ramp.y, ramp.z));
}

// Where a probe is looked up for a ray from `position` along `dir`. With
// box projection, toward the point where the ray leaves the box's inner
// box (where its weight is 1: a box that reaches past a wall by its blend
// distance has its inner face on the wall), as seen from the probe's
// capture point, so the walls are reflected where they stand (parallax
// correction). A point in the blend band is moved onto the inner box
// first. Without box projection, along `dir` itself.
fn probe_direction(p: GpuProbe, position: vec3<f32>, dir: vec3<f32>) -> vec3<f32> {
    if (p.box_min.w < 0.5) {
        return dir;
    }
    let inner_min = p.box_min.xyz + p.blend.xyz;
    let inner_max = p.box_max.xyz - p.blend.xyz;
    let origin = clamp(position, inner_min, inner_max);
    let to_max = inner_max - origin;
    let to_min = inner_min - origin;
    var t = 1e30;
    for (var a = 0; a < 3; a++) {
        if (abs(dir[a]) > 1e-6) {
            t = min(t, max(to_max[a] / dir[a], to_min[a] / dir[a]));
        }
    }
    return origin + dir * t - p.position.xyz;
}

fn gather_probes(
    position: vec3<f32>,
    n: vec3<f32>,
    specular_dir: vec3<f32>,
    lod: f32,
) -> ProbeLight {
    var light: ProbeLight;
    let count = u32(lighting.probe_count.x);
    for (var i = 0u; i < count; i++) {
        let w = probe_weight(probes[i], position);
        if (w <= 0.0) {
            continue;
        }
        let p = probes[i];
        let dir = probe_direction(p, position, specular_dir);
        let local = textureSampleLevel(probe_cubes, ibl_sampler, dir, i32(2u * i), lod);
        let bounce = textureSampleLevel(probe_cubes, ibl_sampler, dir, i32(2u * i + 1u), lod).rgb;
        let local_sh = sh_eval4(p.sh_local, n);
        light.weight += w;
        light.visibility_specular += w * local.a;
        light.visibility_diffuse += w * clamp(local_sh.w, 0.0, 1.0);
        light.local_specular += w * local.rgb;
        light.local_diffuse += w * max(local_sh.rgb, vec3<f32>(0.0));
        light.bounce_specular += w * bounce;
        light.bounce_diffuse += w * sh_irradiance(p.sh_bounce, n);
    }
    // Overlapping probes share a point: past a total of 1 their weights
    // are normalized, and nothing is left for the environment.
    if (light.weight > 1.0) {
        let k = 1.0 / light.weight;
        light.visibility_specular *= k;
        light.visibility_diffuse *= k;
        light.local_specular *= k;
        light.local_diffuse *= k;
        light.bounce_specular *= k;
        light.bounce_diffuse *= k;
        light.weight = 1.0;
    }
    return light;
}

// Image-based lighting (ADR-0031): the split-sum approximation, with Fdez-
// Agüera's multiple-scattering energy compensation, which also supplies a
// roughness-aware Fresnel for splitting energy between specular and
// diffuse. Rough surfaces get a dim, blurred, nearly Fresnel-free
// reflection; smooth ones a sharp one that brightens toward grazing.
fn image_based_lighting(
    n: vec3<f32>,
    geometric_normal: vec3<f32>,
    v: vec3<f32>,
    position: vec3<f32>,
    albedo: vec3<f32>,
    roughness: f32,
    metallic: f32,
    occlusion: f32,
    occlusion_strength: f32,
) -> vec3<f32> {
    let specular_dir = specular_direction(n, v, roughness);
    var prefiltered = textureSampleLevel(
        ibl_specular, ibl_sampler, environment_dir(specular_dir), roughness * lighting.ibl.w
    ).rgb;
    var diffuse_light = irradiance(environment_dir(n));
    var intensity = lighting.ibl.x;
    // Crossfade toward `map_b` (ADR-0040). Lighting is linear in the
    // environment's radiance, so mixing the two maps' lookups, each at
    // its own intensity, is mixing the two lit results. Behind a uniform
    // branch so that at blend 0 the arithmetic is exactly the one-map path.
    let blend = lighting.ibl_b.w;
    if (blend > 0.0) {
        let prefiltered_b = textureSampleLevel(
            ibl_specular_b, ibl_sampler, environment_dir_b(specular_dir), roughness * lighting.ibl.w
        ).rgb;
        let diffuse_light_b = irradiance_b(environment_dir_b(n));
        let weight_a = lighting.ibl.x * (1.0 - blend);
        let weight_b = lighting.ibl_b.x * blend;
        prefiltered = prefiltered * weight_a + prefiltered_b * weight_b;
        diffuse_light = diffuse_light * weight_a + diffuse_light_b * weight_b;
        intensity = 1.0;
    }
    // The ground (ADR-0045): with a ground, each map was prefiltered with
    // its lower half zeroed, and a uniform ground of `lighting.ground.rgb`
    // fills it, after the maps' intensities and the crossfade (it has its
    // own radiance, re-derived every frame from the sun and the sky). Its
    // diffuse share is exactly the plane-horizon view factor (1 - n.y) / 2;
    // its specular share is the lobe below the horizon. Rotating a map
    // turns it around +Y, so neither depends on the rotation. Behind a
    // uniform branch, so without a ground the arithmetic is unchanged.
    if (lighting.ground.w > 0.0) {
        let ground = lighting.ground.rgb;
        prefiltered = prefiltered * intensity
            + ground * ground_lobe(specular_dir.y, roughness * lighting.ibl.w);
        diffuse_light = diffuse_light * intensity + ground * (0.5 - 0.5 * n.y);
        intensity = 1.0;
    }
    // Light probes (ADR-0054): inside a probe's box, the environment
    // reaches only where the probe sees the sky (its visibility, times
    // the environment as it is this frame, so a crossfade or a new
    // intensity needs no recapture), and the probe adds the scene's own
    // light: its surfaces lit by the lights and emission, and by the sky
    // bounced off them, scaled by how bright the sky is now. Outside
    // every box the environment is untouched, and without probes this is
    // a uniform branch never taken.
    if (lighting.probe_count.x > 0.0) {
        let probe = gather_probes(position, n, specular_dir, roughness * lighting.ibl.w);
        if (probe.weight > 0.0) {
            let open = 1.0 - probe.weight;
            let bounce = lighting.probe_bounce.rgb;
            prefiltered = prefiltered * intensity * (probe.visibility_specular + open)
                + probe.local_specular + bounce * probe.bounce_specular;
            diffuse_light = diffuse_light * intensity * (probe.visibility_diffuse + open)
                + probe.local_diffuse + bounce * probe.bounce_diffuse;
            intensity = 1.0;
        }
    }
    return ibl_apply(
        n,
        geometric_normal,
        v,
        albedo,
        roughness,
        metallic,
        occlusion,
        occlusion_strength,
        prefiltered,
        diffuse_light,
    ) * intensity;
}

// The surface's response to image-based light: `prefiltered`, the
// environment along the specular lobe, and `diffuse_light`, its cosine-
// weighted average around the normal (ADR-0031), with occlusion
// (ADR-0043) and horizon fading.
fn ibl_apply(
    n: vec3<f32>,
    geometric_normal: vec3<f32>,
    v: vec3<f32>,
    albedo: vec3<f32>,
    roughness: f32,
    metallic: f32,
    occlusion: f32,
    occlusion_strength: f32,
    prefiltered: vec3<f32>,
    diffuse_light: vec3<f32>,
) -> vec3<f32> {
    let n_dot_v = clamp(dot(n, v), 1e-4, 1.0);
    let r = reflect(-v, n);
    let a = roughness * roughness;
    let brdf = textureSampleLevel(brdf_lut, ibl_sampler, vec2<f32>(n_dot_v, roughness), 0.0).rg;

    let f0 = mix(dielectric_f0(), albedo, metallic);
    // Roughness-aware Fresnel: a rough surface's grazing reflectance
    // rises only to max(1 - roughness, f0), not to 1.
    let fresnel = f0 + (max(vec3<f32>(1.0 - roughness), f0) - f0) * pow(1.0 - n_dot_v, 5.0);
    let single_scatter = fresnel * brdf.x + brdf.y;
    let e_ms = 1.0 - (brdf.x + brdf.y);
    let f_avg = f0 + (vec3<f32>(1.0) - f0) / 21.0;
    let multi_scatter = single_scatter * f_avg / (vec3<f32>(1.0) - e_ms * f_avg) * e_ms;
    let diffuse = albedo * (1.0 - metallic) * (vec3<f32>(1.0) - single_scatter - multi_scatter);

    // Horizon fading (specular occlusion for normal maps): a perturbed
    // normal can reflect the view ray below the actual surface, toward sky
    // the geometry would block. Fade those reflections out instead of
    // letting the bright upper sky glint off every bump at grazing angles.
    let horizon = clamp(1.0 + 1.3 * dot(r, geometric_normal), 0.0, 1.0);

    var specular = single_scatter * prefiltered * (horizon * horizon);
    var scattered = (multi_scatter + diffuse) * diffuse_light;
    // Ambient occlusion (ADR-0043), from the material's occlusion map.
    // Behind a uniform branch, like the crossfade: without a map the
    // effective strength is exactly 0, and the arithmetic stays the
    // pre-occlusion path bit for bit.
    if (occlusion_strength > 0.0) {
        // glTF: lerp(1, ao, strength), applied to indirect light only.
        let ao = 1.0 + occlusion_strength * (occlusion - 1.0);
        // Diffuse and the multiple-scattering term both gather the
        // irradiance, so the map darkens them directly.
        scattered = scattered * ao;
        // Specular occlusion (Lagarde & de Rousiers 2014): a cavity that
        // hides a fraction of the sky hides more of a glossy reflection
        // when seen face-on and less at grazing angles, where the lobe
        // escapes the cavity. Exactly 1 at ao = 1, and ao itself for a
        // fully rough surface.
        let specular_occlusion = clamp(
            pow(n_dot_v + ao, exp2(-16.0 * a - 1.0)) - 1.0 + ao, 0.0, 1.0
        );
        specular = specular * specular_occlusion;
    }
    return specular + scattered;
}

// A fragment's surface, as `shade` and `shade_capture` light it: the
// shading normal (normal-mapped, and reversed on a double-sided
// material's back face), the geometric normal, the view direction, and
// the material's roughness, metallic and occlusion there.
struct Surface {
    n: vec3<f32>,
    geometric_normal: vec3<f32>,
    v: vec3<f32>,
    roughness: f32,
    metallic: f32,
    occlusion: f32,
};

// `front` is the rasterizer's facing. A double-sided material's back face
// (ADR-0049) is the other side of the same thin surface, so its normals,
// the normal map's included, are reversed before lighting, as glTF says.
fn surface_at(in: VertexOutput, front: bool) -> Surface {
    let mr = textureSample(t_mr, s_color, in.uv);
    let roughness = clamp(u.material.x * mr.g, 0.045, 1.0);
    let metallic = clamp(u.material.y * mr.b, 0.0, 1.0);

    var geometric_normal = normalize(in.world_normal);
    // Re-orthogonalize after interpolation (interpolating across a
    // triangle's 3 corners doesn't preserve exact perpendicularity), then
    // build the TBN basis and perturb the normal by the tangent-space
    // normal map. The flat-normal default `(0,0,1)` reproduces
    // `geometric_normal` exactly regardless of `tangent`/`bitangent`'s
    // validity (their coefficients are zero in that case).
    var tangent = normalize(
        in.world_tangent.xyz - geometric_normal * dot(geometric_normal, in.world_tangent.xyz)
    );
    var bitangent = cross(geometric_normal, tangent) * in.world_tangent.w;
    // A rotated UV transform (ADR-0049) turns the map's axes on the
    // surface: for uv' = R(s * uv) + o, the directions of increasing u'
    // and v' are [T B] * diag(1/s) * transpose(R). Unrotated, T and B
    // stand, as they always have under a positive scale.
    let r = u.uv_rotation.xy;
    if (!(r.x == 1.0 && r.y == 0.0)) {
        let t_s = tangent / u.uv_transform.x;
        let b_s = bitangent / u.uv_transform.y;
        tangent = normalize(r.x * t_s + r.y * b_s);
        bitangent = normalize(r.x * b_s - r.y * t_s);
    }
    let tbn = mat3x3<f32>(tangent, bitangent, geometric_normal);
    let sampled_normal = textureSample(t_normal, s_color, in.uv).rgb * 2.0 - vec3<f32>(1.0);
    let scaled_normal = normalize(vec3<f32>(sampled_normal.xy * u.material.z, sampled_normal.z));
    var n = normalize(tbn * scaled_normal);
    // The back of a double-sided surface: everything that faced out of the
    // front faces out of the back. A single-sided material's back faces
    // are culled and never get here, and its flag is 0 regardless, so a
    // mirrored (negatively scaled) mesh keeps its normals.
    if (u.uv_rotation.z > 0.5 && !front) {
        n = -n;
        geometric_normal = -geometric_normal;
    }

    var surface: Surface;
    surface.n = n;
    surface.geometric_normal = geometric_normal;
    surface.v = normalize(view.camera_pos.xyz - in.world_position);
    surface.roughness = roughness;
    surface.metallic = metallic;
    // Occlusion map (ADR-0043): R channel. `u.material.w` is 0 without a
    // map, which `image_based_lighting` takes as "skip occlusion".
    surface.occlusion = textureSample(t_occlusion, s_color, in.uv).r;
    return surface;
}

// Lights and decals by the part of the view they reach (ADR-0109): a
// pipeline built with `CLUSTERED` walks only what clusters.wgsl found in
// its fragment's cluster, in the lists' order, rather than all of them.
override CLUSTERED: bool = false;

// Where the cluster of the fragment at `pixel`, `world_position` starts in
// `clusters`.
fn cluster_at(pixel: vec2<f32>, world_position: vec3<f32>) -> u32 {
    let grid = lighting.cluster_grid;
    let tile = min(vec2<u32>(pixel * lighting.cluster_scale.xy), grid.xy - 1u);
    let depth = dot(world_position - lighting.shadow_camera.xyz, lighting.shadow_forward.xyz);
    let slice = log2(max(depth, 1e-4)) * lighting.cluster_scale.z + lighting.cluster_scale.w;
    let z = u32(clamp(slice, 0.0, f32(grid.z - 1u)));
    return ((z * grid.y + tile.y) * grid.x + tile.x) * grid.w;
}

// Light `i`'s share of the surface's radiance.
fn light_radiance(i: u32, in: VertexOutput, s: Surface, albedo: vec3<f32>) -> vec3<f32> {
    let light = lights[i];
    var l: vec3<f32>;
    var attenuation = 1.0;
    if light.pos_or_dir.w < 0.5 {
        // Directional: `pos_or_dir.xyz` is the direction the light
        // travels, so the direction *toward* the light is its negation.
        l = normalize(-light.pos_or_dir.xyz);
    } else {
        let to_light = light.pos_or_dir.xyz - in.world_position;
        let dist = max(length(to_light), 1e-4);
        l = to_light / dist;
        let range = max(light.range.x, 1e-4);
        let falloff = clamp(1.0 - pow(dist / range, 4.0), 0.0, 1.0);
        attenuation = (falloff * falloff) / (dist * dist);
        if light.pos_or_dir.w > 1.5 {
            // Spot (ADR-0050): KHR_lights_punctual's cone. `range.yz`
            // is 1 / (cos inner - cos outer) and -cos outer times it,
            // so the ramp runs from 0 at the outer cone to 1 at the
            // inner, and is squared for a smooth shoulder.
            let cd = dot(light.spot_dir.xyz, -l);
            let cone = clamp(cd * light.range.y + light.range.z, 0.0, 1.0);
            attenuation = attenuation * (cone * cone);
        }
    }
    var visibility = 1.0;
    if i32(i) == lighting.shadow_caster_index {
        visibility = shadow_visibility(in.world_position, s.geometric_normal, l);
    } else if light.range.w > 0.5 {
        // A local light's shadow slot (ADR-0051); 0 is none.
        visibility = local_shadow_visibility(light, in.world_position, s.geometric_normal, l);
    }

    let contribution = shade_light(s.n, s.v, l, albedo, s.roughness, s.metallic);
    return contribution * light.color_intensity.rgb * light.color_intensity.w * attenuation
        * visibility;
}

// Emission plus every light at the surface.
fn direct_light(in: VertexOutput, s: Surface, albedo: vec3<f32>) -> vec3<f32> {
    // Emissive (ADR-0037): light the surface gives off itself, untouched by
    // lights, shadows or IBL, and free to exceed 1 — exposure and tone
    // mapping (and later bloom) see it as ordinary HDR radiance. It seeds
    // the light sum rather than being added after `ambient + direct`: the
    // two are the same math, but a trailing add changed how radv fuses the
    // final sums, moving two pixels of an existing golden by one level even
    // with emissive at its default of exactly zero. Seeded here, zero
    // emission compiles to the same arithmetic as before.
    let emissive = u.emissive.rgb * textureSample(t_emissive, s_color, in.uv).rgb;
    var radiance = emissive;
    if (CLUSTERED) {
        let base = cluster_at(in.clip_position.xy, in.world_position);
        let head = clusters[base];
        for (var w = head & 255u; w < ((head >> 8u) & 255u); w++) {
            for (var bits = clusters[base + 1u + w]; bits != 0u; bits &= bits - 1u) {
                let i = w * 32u + firstTrailingBit(bits);
                radiance += light_radiance(i, in, s, albedo);
            }
        }
        return radiance;
    }
    for (var i = 0u; i < lighting.count; i++) {
        radiance += light_radiance(i, in, s, albedo);
    }
    return radiance;
}

// Fluids on surfaces (ADR-0109): a pipeline built with `DECALS` wets what
// it draws wherever a decal's box holds it, before it's lit.
override DECALS: bool = false;

struct GpuDecal {
    // The rows that take a world position into the decal's box, -1 to 1
    // along each axis; y points out of the surface.
    x: vec4<f32>,
    y: vec4<f32>,
    z: vec4<f32>,
    // xyz: its center. w: the radius around its box.
    sphere: vec4<f32>,
    // xyz: the unit y axis. w: its smaller half size, metres.
    up: vec4<f32>,
    // The fluid's own color, and how much a film of it hides.
    body: vec4<f32>,
    // What it leaves when it's dry, and how much of it.
    dry: vec4<f32>,
    // rgb: how much light it absorbs at its deepest, there and back.
    // w: the reflectance of its surface, face on.
    film: vec4<f32>,
    // x: wet roughness. y: how much it darkens what it soaks. z: dry
    // roughness. w: how dry it is, 0 to 1.
    surface: vec4<f32>,
    // x: softness. y: irregularity. z: seed. w: strength, negated for a
    // box rather than a blob; -2 for the band over a body of water, whose
    // `look` is its height, the band's and how much it levels bumps.
    shape: vec4<f32>,
    // x, y: the cosines between which it fades in by angle. z: how much
    // it levels bumps. w: how far its edge rounds over.
    look: vec4<f32>,
};

fn decal_hash(p: vec2<i32>, seed: u32) -> f32 {
    let q = bitcast<vec2<u32>>(p);
    var h = q.x * 0x8da6b343u + q.y * 0xd8163841u + seed * 0xcb1ab31fu;
    h = (h ^ (h >> 16u)) * 0x7feb352du;
    h = (h ^ (h >> 15u)) * 0x846ca68bu;
    h = h ^ (h >> 16u);
    return f32(h & 0xffffffu) / 16777215.0;
}

// Smooth noise, -1 to 1, one cell a unit.
fn decal_noise(p: vec2<f32>, seed: u32) -> f32 {
    let i = vec2<i32>(floor(p));
    let f = fract(p);
    let s = f * f * (3.0 - 2.0 * f);
    let a = decal_hash(i, seed);
    let b = decal_hash(i + vec2<i32>(1, 0), seed);
    let c = decal_hash(i + vec2<i32>(0, 1), seed);
    let d = decal_hash(i + vec2<i32>(1, 1), seed);
    return mix(mix(a, b, s.x), mix(c, d, s.x), s.y) * 2.0 - 1.0;
}

// How far inside a decal's outline `q` (its box's x and z) is: 0 on the
// edge, 1 in the middle, negative outside.
fn decal_inside(q: vec2<f32>, shape: vec4<f32>) -> f32 {
    let seed = u32(shape.z);
    if (shape.w < 0.0) {
        let rough = decal_noise(q * 5.0, seed) * 0.6 + decal_noise(q * 13.0, seed + 1u) * 0.4;
        return 1.0 - max(abs(q.x), abs(q.y)) - shape.y * 0.35 * (0.5 + 0.5 * rough);
    }
    let r = length(q);
    let way = q / max(r, 1e-4);
    // Around the rim the noise closes on itself: a few broad lobes, and
    // where a drop breaks up, narrow fingers.
    let lobes = 0.5 - 0.5 * decal_noise(way * 1.7 + 8.0, seed);
    let finger = max(decal_noise(way * 3.4, seed + 1u), 0.0);
    let rim = 1.0 - shape.y * (0.3 * lobes + 0.4 * (1.0 - finger * finger));
    let main = 1.0 - r / rim;
    if (main > 0.0 || shape.y < 0.2) {
        return main;
    }
    // Past it, droplets thrown from the rim: one to a cell, some of them,
    // smaller further out.
    let cell = floor(q * 6.0);
    let at = vec2<i32>(cell);
    let spot = (cell + 0.3 + 0.4 * vec2<f32>(decal_hash(at, seed + 2u), decal_hash(at, seed + 3u)))
        / 6.0;
    let far = length(spot);
    let size = 0.05 * decal_hash(at, seed + 4u) * (1.15 - far);
    if (far > 0.94 || decal_hash(at, seed + 5u) > shape.y) {
        return -1.0;
    }
    return 1.0 - length(q - spot) / max(size, 1e-4);
}

struct Wetness {
    // How much is soaked, darkening it; the most of any decal.
    soak: f32,
    // What the films absorb; the most of any, by channel.
    absorbed: vec3<f32>,
    // What covers the surface's own color: color times cover, and cover.
    paint: vec4<f32>,
    f0: f32,
};

// One decal's wetting of the surface at `position`, `pixel` metres across.
fn wet_by(
    i: u32, position: vec3<f32>, pixel: f32, s: ptr<function, Surface>, wet: ptr<function, Wetness>
) {
    let p = vec3<f32>(
        dot(decals[i].x, vec4<f32>(position, 1.0)),
        dot(decals[i].y, vec4<f32>(position, 1.0)),
        dot(decals[i].z, vec4<f32>(position, 1.0)),
    );
    if (any(abs(p) >= vec3<f32>(1.0))) {
        return;
    }
    let d = decals[i];
    // What stands in a body of water (ADR-0111): soaked up to it and a
    // ragged band over it, which glistens.
    if (d.shape.w < -2.5) {
        // What a stream runs by (ADR-0113): its box lies along it, y out of
        // its surface, and reaches past its edges.
        let ragged = decal_noise(position.xz * 1.7 + position.y, 43u) * 0.3
            + decal_noise(position.xz * 6.0 - position.y * 3.0, 44u) * 0.2;
        let over = p.y * d.look.x / d.look.y;
        let damp = (1.0 - smoothstep(0.3, 1.0, over + ragged))
            * (1.0 - smoothstep(0.72, 1.0, abs(p.x) + ragged * 0.25))
            * (1.0 - smoothstep(0.85, 1.0, abs(p.z)));
        (*wet).soak = max((*wet).soak, d.surface.y * damp);
        (*wet).f0 = mix((*wet).f0, d.film.w, damp);
        (*s).roughness = min((*s).roughness, mix(1.0, max(d.surface.x, 0.2), damp * 0.85));
        (*s).n = normalize(mix((*s).n, (*s).geometric_normal, d.look.z * 0.35 * damp));
        return;
    }
    if (d.shape.w < -1.5) {
        let ragged = decal_noise(position.xz * 1.7, 41u) * 0.35 + decal_noise(position.xz * 6.0, 42u) * 0.2;
        let over = (position.y - d.look.x) / d.look.y;
        let damp = 1.0 - smoothstep(0.35, 1.0, over + ragged * step(0.0, over));
        let glossy = damp * smoothstep(-0.15, 0.1, over);
        (*wet).soak = max((*wet).soak, d.surface.y * damp);
        (*wet).f0 = mix((*wet).f0, d.film.w, damp);
        (*s).roughness = mix((*s).roughness, max(d.surface.x, 0.16), glossy * 0.75);
        (*s).n = normalize(mix((*s).n, (*s).geometric_normal, d.look.z * 0.6 * glossy));
        return;
    }
    let normal = (*s).geometric_normal;
    let facing = smoothstep(d.look.y, d.look.x, dot(normal, d.up.xyz));
    let inside = decal_inside(p.xz, d.shape);
    if (facing <= 0.0 || inside <= 0.0) {
        return;
    }
    // Never sharper than a pixel.
    let soft = max(d.shape.x, pixel / d.up.w);
    let cover = smoothstep(0.0, soft, inside) * facing * clamp((1.0 - abs(p.y)) * 4.0, 0.0, 1.0)
        * abs(d.shape.w);
    // Deep in the middle, thin at the edge, which dries first.
    let depth = clamp(inside * 2.0, 0.0, 1.0);
    let damp = smoothstep(0.0, 0.35, 0.35 + 0.65 * depth - d.surface.w) * cover;
    let stain = (cover - damp) * d.dry.a;

    (*wet).soak = max((*wet).soak, d.surface.y * damp);
    (*wet).absorbed = max((*wet).absorbed, d.film.rgb * ((0.25 + 0.75 * depth) * damp));
    let body = d.body.a * mix(0.7, 1.0, depth) * damp;
    let hidden = body + stain;
    (*wet).paint = (*wet).paint * (1.0 - hidden) + vec4<f32>(d.body.rgb * body + d.dry.rgb * stain, hidden);
    (*wet).f0 = mix((*wet).f0, d.film.w, damp);
    (*s).metallic *= 1.0 - hidden;
    (*s).roughness = mix(mix((*s).roughness, d.surface.z, stain), d.surface.x, damp);

    // The film lies level over the bumps, and rounds over within 3 cm of
    // its edge: a small drop is a bead, a puddle flat but for its rim.
    let out = p.x * d.x.xyz * d.up.w + p.z * d.z.xyz * d.up.w;
    let band = clamp(0.03 / d.up.w, 0.02, 1.0);
    let edge = clamp(1.0 - inside / band, 0.0, 1.0) * d.look.w * damp;
    (*s).n = normalize(mix((*s).n, normal, d.look.z * damp) + (out - normal * dot(out, normal)) * edge);
    // A bead turns through an angle within a pixel, which blurs its glint
    // over that much: without it a lamp's would fall between pixels.
    if (edge > 0.0) {
        let turn = d.look.w * damp * min(pixel / (band * d.up.w), 1.0);
        let alpha = (*s).roughness * (*s).roughness;
        (*s).roughness = sqrt(sqrt(alpha * alpha + turn * turn));
    }
}

// Every decal's wetting of the surface at `in`, in the scene's order:
// changes `s`, and returns what its base color becomes.
fn wetted(in: VertexOutput, s: ptr<function, Surface>, albedo: vec3<f32>) -> vec3<f32> {
    let pixel = length(fwidth(in.world_position));
    var wet = Wetness(0.0, vec3<f32>(0.0), vec4<f32>(0.0), see_through_f0);
    if (CLUSTERED) {
        let base = cluster_at(in.clip_position.xy, in.world_position);
        let head = clusters[base];
        let start = base + 1u + lighting.decal_count.y;
        for (var w = (head >> 16u) & 255u; w < (head >> 24u); w++) {
            for (var bits = clusters[start + w]; bits != 0u; bits &= bits - 1u) {
                wet_by(w * 32u + firstTrailingBit(bits), in.world_position, pixel, s, &wet);
            }
        }
    } else {
        for (var i = 0u; i < lighting.decal_count.x; i++) {
            wet_by(i, in.world_position, pixel, s, &wet);
        }
    }
    see_through_f0 = wet.f0;
    return albedo * ((1.0 - wet.soak) * (1.0 - wet.paint.a)) * exp(-wet.absorbed) + wet.paint.rgb;
}

// Ambient occlusion (ADR-0105) darkens only the environment's light, once
// the whole frame's depth is known, so the main pass then also writes how
// much of each pixel's color that is, haze included. Like haze, the
// pipelines are built both ways.
override AMBIENT_OCCLUSION: bool = false;
var<private> indirect: vec3<f32>;

struct SurfaceOutput {
    @location(0) color: vec4<f32>,
    @location(1) indirect: vec4<f32>,
};

// The lit color of the surface at `in` with base color `base_color`:
// every light, image-based lighting and emission. Shared by the three
// fragment entry points below, which differ only in what they do with the
// base color's alpha (ADR-0048).
fn shade(in: VertexOutput, base_color: vec4<f32>, front: bool) -> vec3<f32> {
    var s = surface_at(in, front);
    var albedo = base_color.rgb;
    // `uv_rotation.w`: a mesh that takes no decals.
    if (DECALS && u.uv_rotation.w < 0.5) {
        albedo = wetted(in, &s, albedo);
    }
    // Emission plus every light (seeded, see `direct_light`).
    let radiance = direct_light(in, s, albedo);
    let ambient = image_based_lighting(
        s.n,
        s.geometric_normal,
        s.v,
        in.world_position,
        albedo,
        s.roughness,
        s.metallic,
        s.occlusion,
        u.material.w,
    );
    if (AMBIENT_OCCLUSION) {
        indirect = ambient;
    }
    return ambient + radiance;
}

// A light probe's capture (ADR-0054) renders the scene into two layers at
// once, which add up to what it sees but are kept apart so the sky can
// change without a recapture. `local` is the surface lit by every light,
// its emission, and the probes' local light (the previous capture pass's,
// for the next bounce); its alpha is 1, so the sky visibility is what no
// surface covers. `bounce` is the surface lit only by a uniform sky of
// radiance 1, through the probes' sky visibility and bounce (or, outside
// every probe, the whole of it), which the main pass scales by the sky's
// brightness. No environment map is read: a capture doesn't depend on it.
struct CaptureOutput {
    @location(0) local: vec4<f32>,
    @location(1) bounce: vec4<f32>,
};

fn shade_capture(in: VertexOutput, base_color: vec4<f32>, front: bool) -> CaptureOutput {
    let s = surface_at(in, front);
    let radiance = direct_light(in, s, base_color.rgb);
    var probe: ProbeLight;
    if (lighting.probe_count.x > 0.0) {
        let specular_dir = specular_direction(s.n, s.v, s.roughness);
        probe = gather_probes(
            in.world_position, s.n, specular_dir, s.roughness * lighting.ibl.w
        );
    }
    let open = 1.0 - probe.weight;
    let local = ibl_apply(
        s.n,
        s.geometric_normal,
        s.v,
        base_color.rgb,
        s.roughness,
        s.metallic,
        s.occlusion,
        u.material.w,
        probe.local_specular,
        probe.local_diffuse,
    );
    let bounce = ibl_apply(
        s.n,
        s.geometric_normal,
        s.v,
        base_color.rgb,
        s.roughness,
        s.metallic,
        s.occlusion,
        u.material.w,
        vec3<f32>(probe.visibility_specular + open) + probe.bounce_specular,
        vec3<f32>(probe.visibility_diffuse + open) + probe.bounce_diffuse,
    );
    var out: CaptureOutput;
    out.local = vec4<f32>(radiance + local, 1.0);
    out.bounce = vec4<f32>(bounce, 1.0);
    return out;
}

// Distance haze (ADR-0071): exponential height fog between the camera and
// a surface, integrated exactly along the view ray past the start
// distance. The extinction at height y is `density · exp(−falloff · (y −
// base))`, so over a stretch of ray of length L that starts where it's σ
// and climbs Δy its optical depth is `σ · L · (1 − e^(−falloff·Δy)) /
// (falloff·Δy)`, the last factor 1 for a level ray or no falloff. The surface keeps `T = e^(−depth)` of
// its light and the haze adds `(1 − T)` of what it scatters toward the
// eye: the sky's color in the view direction (above the horizon; the
// horizon's looking down), from a table the CPU blurs and turns into the
// world each frame, plus the sun's light through a Henyey-Greenstein
// lobe. Applied once per fragment to the final color, before MSAA's
// resolve, bloom and tone mapping, so every sample keeps its own
// surface's haze. Light-probe captures never apply it.

// Rows of `lighting.haze_sky`, their elevations in degrees, and entries
// per row (ibl.rs's HAZE_ELEVATIONS, gpu.rs's HAZE_AZIMUTHS).
const HAZE_ROWS: u32 = 5u;

// Whether this pipeline draws haze at all: the main pass's pipelines are
// built both ways (gpu.rs), so a frame without haze runs a shader with
// none of its code, exactly the one from before haze existed.
override HAZE: bool = false;
const HAZE_AZIMUTHS: u32 = 24u;

fn haze_elevation(row: u32) -> f32 {
    let e = array<f32, 5>(0.0, 10.0, 25.0, 45.0, 90.0);
    return e[row];
}

fn haze_sky_row(row: u32, x: f32) -> vec3<f32> {
    let k0 = u32(floor(x)) % HAZE_AZIMUTHS;
    let k1 = (k0 + 1u) % HAZE_AZIMUTHS;
    let f = x - floor(x);
    let base = row * HAZE_AZIMUTHS;
    return mix(lighting.haze_sky[base + k0].rgb, lighting.haze_sky[base + k1].rgb, f);
}

// The haze's sky color along unit direction `v`.
fn haze_sky(v: vec3<f32>) -> vec3<f32> {
    let elevation = degrees(asin(clamp(v.y, 0.0, 1.0)));
    var row = 0u;
    for (var r = 1u; r < HAZE_ROWS - 1u; r++) {
        if (elevation >= haze_elevation(r)) {
            row = r;
        }
    }
    let e0 = haze_elevation(row);
    let t = clamp((elevation - e0) / (haze_elevation(row + 1u) - e0), 0.0, 1.0);
    let x = (atan2(v.z, v.x) + PI) / (2.0 * PI) * f32(HAZE_AZIMUTHS);
    return mix(haze_sky_row(row, x), haze_sky_row(row + 1u, x), t);
}

// The share of the light from `world_position` that reaches the camera
// through the haze whose uniform is `haze` (x: extinction at the camera,
// y: falloff, z: start distance) seen from `origin`.
// particle_shader.wgsl's `particle_haze` repeats it.
fn haze_transmittance(haze: vec4<f32>, origin: vec3<f32>, world_position: vec3<f32>) -> f32 {
    let ray = world_position - origin;
    let distance = length(ray);
    if (distance <= haze.z) {
        return 1.0;
    }
    let v = ray / distance;
    let travel = distance - haze.z;
    let sigma = haze.x * exp(clamp(-haze.y * v.y * haze.z, -80.0, 80.0));
    let x = clamp(haze.y * v.y * travel, -80.0, 80.0);
    var climb = 1.0 - x * (0.5 - x / 6.0);
    if (abs(x) > 0.01) {
        climb = (1.0 - exp(-x)) / x;
    }
    return exp(-sigma * travel * climb);
}

fn apply_haze(color: vec3<f32>, world_position: vec3<f32>) -> vec3<f32> {
    if (!HAZE) {
        return color;
    }
    let transmittance =
        haze_transmittance(lighting.haze, lighting.haze_origin.xyz, world_position);
    if (transmittance >= 1.0) {
        return color;
    }
    if (AMBIENT_OCCLUSION) {
        indirect *= transmittance;
    }
    let v = normalize(world_position - lighting.haze_origin.xyz);
    let g = lighting.haze_sun.w;
    let lobe = 1.0 + g * g - 2.0 * g * dot(v, lighting.haze_sun_dir.xyz);
    let phase = (1.0 - g * g) / (4.0 * PI * pow(max(lobe, 1e-4), 1.5));
    let inscatter = haze_sky(v) + lighting.haze_sun.rgb * phase;
    return mix(inscatter, color, transmittance);
}

// The base color: the texture times `u.color`, whose alpha is the
// material's `alpha` factor (ADR-0048).
fn base_color_at(uv: vec2<f32>) -> vec4<f32> {
    return textureSample(t_color, s_color, uv) * u.color;
}

// `alpha_mode = "opaque"`: alpha is ignored (glTF).
@fragment
fn fs_main(in: VertexOutput, @builtin(front_facing) front: bool) -> SurfaceOutput {
    var out: SurfaceOutput;
    out.color = vec4<f32>(apply_haze(shade(in, base_color_at(in.uv), front), in.world_position), 1.0);
    out.indirect = vec4<f32>(indirect, 1.0);
    return out;
}

// See-through view-model surfaces (ADR-0122 follow-up): standard PBR + IBL +
// emissive with premultiplied alpha output over the finished world and opaque
// view models, writing no depth.
@fragment
fn fs_main_blend(in: VertexOutput, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    let base_color = base_color_at(in.uv);
    let color = apply_haze(shade(in, base_color, front), in.world_position);
    return vec4<f32>(color * base_color.a, base_color.a);
}

struct CutoutOutput {
    @location(0) color: vec4<f32>,
    @location(1) indirect: vec4<f32>,
    @builtin(sample_mask) mask: u32,
};

// How many of a pixel's `samples` a cutout covers (ADR-0048): alpha
// against the cutoff, sharpened by its screen-space rate of change so the
// edge ramps over about one pixel (Castaño's alpha-to-coverage), then
// rounded to whole samples. With one sample, or where alpha doesn't vary
// across the pixel, it's exactly glTF's test, alpha >= cutoff. Computed
// here, not by the hardware's alpha-to-coverage, whose dither patterns
// differ between drivers.
fn cutout_samples(alpha: f32, cutoff: f32, samples: u32) -> u32 {
    let rate = fwidth(alpha);
    if (samples == 1u || rate < 1e-5) {
        return select(0u, samples, alpha >= cutoff);
    }
    let ramp = (alpha - cutoff) / rate + 0.5;
    return u32(floor(clamp(ramp, 0.0, 1.0) * f32(samples) + 0.5));
}

// `alpha_mode = "mask"`: a cutout at `u.emissive.w`, the material's
// `alpha_cutoff`, covering whole MSAA samples (`view.camera_pos.w` is the
// pass's sample count). Uncovered samples keep what's behind, depth
// included, so the sky, other geometry and particles show through.
@fragment
fn fs_main_mask(in: VertexOutput, @builtin(front_facing) front: bool) -> CutoutOutput {
    let base_color = base_color_at(in.uv);
    let covered = cutout_samples(base_color.a, u.emissive.w, u32(view.camera_pos.w));
    var out: CutoutOutput;
    out.color = vec4<f32>(apply_haze(shade(in, base_color, front), in.world_position), 1.0);
    out.indirect = vec4<f32>(indirect, 1.0);
    // The lowest `covered` bits. A pass has at most 16 samples.
    out.mask = (1u << covered) - 1u;
    if (covered == 0u) {
        discard;
    }
    return out;
}

// Levels of detail crossfading (ADR-0068). Near a switch both levels are
// drawn, each keeping the samples the other leaves: a fade code's low
// seven bits are the finer level's weight `w` in 127ths, and its top bit
// says this is the coarser level, which keeps the rest. Sample `j` of a
// pixel keeps for the finer level when `(j + b) / n < w`, `b` the pixel's
// place in a 4x4 ordered (Bayer) dither, so `n` samples and 16 pixels
// give `16 n` steps of coverage. The kept samples are rotated by another
// per-pixel number, so they don't always line up with the low samples a
// cutout's coverage keeps. Fixed patterns, no noise: every frame, and
// every driver, keeps the same samples.
fn bayer4(p: vec2<u32>) -> f32 {
    let m = array<u32, 16>(0u, 8u, 2u, 10u, 12u, 4u, 14u, 6u, 3u, 11u, 1u, 9u, 15u, 7u, 13u, 5u);
    return (f32(m[(p.y & 3u) * 4u + (p.x & 3u)]) + 0.5) / 16.0;
}

// The samples of the pixel at `position` (a fragment's framebuffer
// position) a level with fade code `code` covers, of `samples`.
fn fade_mask(code: u32, position: vec2<f32>, samples: u32) -> u32 {
    let all = (1u << samples) - 1u;
    if (code == 0u) {
        return all;
    }
    let p = vec2<u32>(position);
    let w = f32(code & 127u) / 127.0;
    let n = f32(samples);
    let kept = u32(clamp(ceil(n * w - bayer4(p)), 0.0, n));
    var mask = (1u << kept) - 1u;
    let r = (p.x * 3u + p.y * 5u + (p.x >> 2u) * 7u) % samples;
    mask = ((mask << r) | (mask >> (samples - r))) & all;
    if ((code & 128u) != 0u) {
        mask = ~mask & all;
    }
    return mask;
}

// `fs_main` and `fs_main_mask` for a crossfading level
// of detail: the same surface, covering only its fade's samples.
@fragment
fn fs_main_faded(in: VertexOutput, @builtin(front_facing) front: bool) -> CutoutOutput {
    let mask = fade_mask(in.fade, in.clip_position.xy, u32(view.camera_pos.w));
    var out: CutoutOutput;
    let color = shade(in, base_color_at(in.uv), front);
    out.color = vec4<f32>(apply_haze(color, in.world_position), 1.0);
    out.indirect = vec4<f32>(indirect, 1.0);
    out.mask = mask;
    if (mask == 0u) {
        discard;
    }
    return out;
}

@fragment
fn fs_main_mask_faded(in: VertexOutput, @builtin(front_facing) front: bool) -> CutoutOutput {
    let samples = u32(view.camera_pos.w);
    let base_color = base_color_at(in.uv);
    let covered = cutout_samples(base_color.a, u.emissive.w, samples);
    var out: CutoutOutput;
    out.color = vec4<f32>(apply_haze(shade(in, base_color, front), in.world_position), 1.0);
    out.indirect = vec4<f32>(indirect, 1.0);
    out.mask = ((1u << covered) - 1u) & fade_mask(in.fade, in.clip_position.xy, samples);
    if (out.mask == 0u) {
        discard;
    }
    return out;
}

// The depth prepass's entry points (ADR-0085): a cutout's or a
// crossfade's samples, depth only. The main pass then shades what they
// left in front with `fs_main` and an `Equal` depth
// test, which needs no discard, so hidden needles cost no shading.
struct PrepassOutput {
    @builtin(sample_mask) mask: u32,
};

@fragment
fn fs_prepass_mask(in: VertexOutput) -> PrepassOutput {
    let covered = cutout_samples(base_color_at(in.uv).a, u.emissive.w, u32(view.camera_pos.w));
    var out: PrepassOutput;
    out.mask = (1u << covered) - 1u;
    if (covered == 0u) {
        discard;
    }
    return out;
}

@fragment
fn fs_prepass_faded(in: VertexOutput) -> PrepassOutput {
    var out: PrepassOutput;
    out.mask = fade_mask(in.fade, in.clip_position.xy, u32(view.camera_pos.w));
    if (out.mask == 0u) {
        discard;
    }
    return out;
}

@fragment
fn fs_prepass_mask_faded(in: VertexOutput) -> PrepassOutput {
    let samples = u32(view.camera_pos.w);
    let covered = cutout_samples(base_color_at(in.uv).a, u.emissive.w, samples);
    var out: PrepassOutput;
    out.mask = ((1u << covered) - 1u) & fade_mask(in.fade, in.clip_position.xy, samples);
    if (out.mask == 0u) {
        discard;
    }
    return out;
}

// The capture's entry points (ADR-0054), one per alpha mode, as the main
// pass's: opaque; a cutout, one sample, so exactly glTF's alpha test; and
// "blend", over black, both layers scaled by alpha: a probe doesn't sort,
// so what's behind tinted glass isn't in it, and what lets the scene
// through (`transmission`) isn't captured at all (ADR-0107). Each covers
// its pixel (alpha 1 in `local`), so glass hides the sky from a probe.
@fragment
fn fs_capture(in: VertexOutput, @builtin(front_facing) front: bool) -> CaptureOutput {
    return shade_capture(in, base_color_at(in.uv), front);
}

@fragment
fn fs_capture_mask(in: VertexOutput, @builtin(front_facing) front: bool) -> CaptureOutput {
    let base_color = base_color_at(in.uv);
    let out = shade_capture(in, base_color, front);
    if (cutout_samples(base_color.a, u.emissive.w, 1u) == 0u) {
        discard;
    }
    return out;
}

@fragment
fn fs_capture_blend(in: VertexOutput, @builtin(front_facing) front: bool) -> CaptureOutput {
    let base_color = base_color_at(in.uv);
    var out = shade_capture(in, base_color, front);
    out.local = vec4<f32>(out.local.rgb * base_color.a, 1.0);
    out.bounce = vec4<f32>(out.bounce.rgb * base_color.a, 1.0);
    return out;
}
