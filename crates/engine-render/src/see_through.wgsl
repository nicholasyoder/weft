// ---------------------------------------------------------------------------
// see_through.wgsl — what's drawn over the finished opaque scene (ADR-0107):
// `alpha_mode = "blend"` surfaces and blended, soft or lit particles
// (ADR-0108), sorted back to front. gpu/see_through.rs appends it to the
// static and the skinned shaders with their pbr_fragment.wgsl, and sets
// LIGHTS_GROUP to their lighting group, which these two join.
// ---------------------------------------------------------------------------

// The opaque scene's color, and what was drawn over it since: linear
// radiance, haze included, one texel a pixel. 1x1 when nothing reads it.
@group(LIGHTS_GROUP) @binding(12)
var scene_color: texture_2d<f32>;
// The opaque scene's depth along the view direction, in metres, of each
// pixel's first sample; the far plane where there's only sky.
@group(LIGHTS_GROUP) @binding(13)
var scene_depth: texture_2d<f32>;

// A point's distance from the camera along the view direction, metres.
fn view_depth(p: vec3<f32>) -> f32 {
    return dot(p - lighting.shadow_camera.xyz, lighting.shadow_forward.xyz);
}

// Where a world point is in the frame, 0 to 1 from the top left; z <= 0
// behind the camera.
fn frame_uv(p: vec3<f32>) -> vec3<f32> {
    let clip = view.view_proj * vec4<f32>(p, 1.0);
    return vec3<f32>(clip.xy / clip.w * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5), clip.w);
}

// What's behind the surface, through it: the scene where the refracted
// view ray ends (the far side of `thickness` metres, or the opaque surface
// behind a body with none), less what the material absorbs on the way.
// `inside` is a body seen from within.
fn scene_through(in: VertexOutput, s: Surface, inside: bool) -> vec3<f32> {
    let thickness = u.see_through.w;
    let size = vec2<f32>(textureDimensions(scene_depth));
    let pixel = vec2<i32>(in.clip_position.xy);
    let here = view_depth(in.world_position);
    let forward = lighting.shadow_forward.xyz;
    let ray = -s.v;
    var bent = ray;
    if (dot(ray, s.n) < 0.0) {
        bent = refract(ray, s.n, select(1.0 / u.see_through.y, u.see_through.y, inside));
        if (dot(bent, bent) < 0.5) {
            // Total internal reflection: nothing gets through.
            return vec3<f32>(0.0);
        }
    }

    let straight_depth = textureLoad(scene_depth, pixel, 0).r;
    var path = max(straight_depth - here, 0.0) / max(dot(ray, forward), 0.05);
    if (thickness > 0.0) {
        path = thickness / max(dot(bent, -s.n), 0.25);
    }
    let end = frame_uv(in.world_position + bent * path);
    let start = frame_uv(in.world_position);
    var uv = in.clip_position.xy / size;
    if (end.z > 0.0) {
        uv += (end.xy - start.xy) * u.see_through.z;
    }
    uv = clamp(uv, 0.5 / size, 1.0 - 0.5 / size);

    // The lookup blends four texels: if any is of something in front of
    // this surface, it isn't behind it, and the view isn't bent here.
    let corner = vec2<i32>(floor(uv * size - 0.5));
    let last = vec2<i32>(size) - 1;
    var nearest = 1e30;
    for (var k = 0; k < 4; k++) {
        let texel = clamp(corner + vec2<i32>(k & 1, k >> 1u), vec2<i32>(0), last);
        nearest = min(nearest, textureLoad(scene_depth, texel, 0).r);
    }
    var color: vec3<f32>;
    var behind: f32;
    if (nearest < here * 0.999) {
        color = textureLoad(scene_color, pixel, 0).rgb;
        behind = straight_depth;
    } else {
        color = textureSampleLevel(scene_color, ibl_sampler, uv, 0.0).rgb;
        behind = textureLoad(scene_depth, vec2<i32>(uv * size), 0).r;
    }

    if (thickness <= 0.0) {
        // Seen from within, the body lies on this side of the surface.
        path = select(max(behind - here, 0.0) / max(dot(bent, forward), 0.05), 0.0, inside);
    }
    // The scene's color has the haze from the camera to it; what lies on
    // this side of the surface is the surface's own.
    let haze = apply_haze(vec3<f32>(0.0), in.world_position);
    return max(color - haze, vec3<f32>(0.0)) * exp(-u.absorption.rgb * path);
}

// A see-through surface's color times its coverage, and its coverage.
fn see_through(in: VertexOutput, front: bool) -> vec4<f32> {
    let base = base_color_at(in.uv);
    let s = surface_at(in, front);
    let ior = u.see_through.y;
    let n_dot_v = clamp(dot(s.n, s.v), 1e-4, 1.0);
    let edge = (ior - 1.0) / (ior + 1.0);
    see_through_f0 = edge * edge;
    // The back of a double-sided body without a thickness is its surface
    // from within, where light leaving at a slant is reflected more, and
    // past the critical angle all of it.
    let inside = !front && u.uv_rotation.z > 0.5 && u.see_through.w <= 0.0
        && u.see_through.x > 0.0;
    if (inside) {
        let sin2 = ior * ior * (1.0 - n_dot_v * n_dot_v);
        let out_cos = sqrt(max(1.0 - sin2, 0.0));
        see_through_f0 += (1.0 - see_through_f0) * pow(1.0 - out_cos, 5.0);
    }

    // The clear share of a dielectric's body has no diffuse of its own.
    let clear = u.see_through.x * (1.0 - s.metallic);
    let albedo = base.rgb * (1.0 - clear);
    let lit = direct_light(in, s, albedo) + image_based_lighting(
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
    var color = apply_haze(lit, in.world_position);
    if (clear > 0.0) {
        // What isn't reflected gets in (`ibl_apply`'s single scatter).
        let brdf = textureSampleLevel(
            brdf_lut, ibl_sampler, vec2<f32>(n_dot_v, s.roughness), 0.0
        ).rg;
        let f0 = see_through_f0;
        let fresnel = f0 + (max(1.0 - s.roughness, f0) - f0) * pow(1.0 - n_dot_v, 5.0);
        let entered = 1.0 - clamp(fresnel * brdf.x + brdf.y, 0.0, 1.0);
        color += scene_through(in, s, inside) * base.rgb * (clear * entered);
    }
    return vec4<f32>(color * base.a, base.a);
}

@fragment
fn fs_see_through(in: VertexOutput, @builtin(front_facing) front: bool) -> @location(0) vec4<f32> {
    return see_through(in, front);
}

struct FadedOutput {
    @location(0) color: vec4<f32>,
    @builtin(sample_mask) mask: u32,
};

// A level of detail while it crossfades (ADR-0068): the samples its
// neighbour leaves it.
@fragment
fn fs_see_through_faded(
    in: VertexOutput,
    @builtin(front_facing) front: bool,
) -> FadedOutput {
    var out: FadedOutput;
    out.color = see_through(in, front);
    out.mask = fade_mask(in.fade, in.clip_position.xy, u32(view.camera_pos.w));
    return out;
}
