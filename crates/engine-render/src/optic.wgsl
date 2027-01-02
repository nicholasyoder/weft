// ---------------------------------------------------------------------------
// optic.wgsl — Optical sights on ViewModel lens meshes:
//   mode 0: Collimated 1x reflex / holographic sight (reticle at optical infinity)
//   mode 1: Magnified Picture-in-Picture (PiP) scope ocular lens (HDR target +
//           exit-pupil eye-relief scope shadow + FFP/SFP reticle + lens rim)
//   mode 2: Magnified single-pass FOV-zoom fallback (transparent glass +
//           exit-pupil scope shadow + FFP/SFP reticle over zoomed main pass)
// ---------------------------------------------------------------------------

struct OpticUniform {
    // Lens mesh local-to-camera-space transform.
    model_cam: mat4x4<f32>,
    // Camera-space to clip-space projection (view_model_fov_y, vm near/far).
    vm_proj: mat4x4<f32>,
    // Optic orthonormal basis in camera space (+X right, +Y up, forward = -Z of optic).
    optic_right: vec4<f32>,
    optic_up: vec4<f32>,
    optic_forward: vec4<f32>,
    // xyz: optic center in camera space; w: k_fov = tan(fov_main/2) / tan(fov_vm/2).
    optic_center_kfov: vec4<f32>,
    // x: lens_radius, y: magnification, z: eye_relief, w: exit_pupil.
    lens_params: vec4<f32>,
    // x: relief_tolerance, y: distortion, z: tan_half_pip, w: reticle_angular_size.
    scope_params: vec4<f32>,
    // rgb: linear HDR reticle_color; w: reticle_reference_zoom.
    reticle_color_ref: vec4<f32>,
    // rgb: collimated glass tint; w: collimated tint_alpha.
    tint: vec4<f32>,
    // x: mode (0 = collimated, 1 = pip, 2 = fov_zoom)
    // y: reticle_kind (0 = dot, 1 = circle_dot, 2 = chevron_bdc, 3 = mil_crosshair, 4 = custom)
    // z: focal_plane (0 = first, 1 = second)
    // w: active (1 = on, 0 = off)
    flags: vec4<u32>,
};

@group(0) @binding(0)
var<uniform> optic: OpticUniform;
@group(0) @binding(1)
var pip_tex: texture_2d<f32>;
@group(0) @binding(2)
var pip_sampler: sampler;
@group(0) @binding(3)
var reticle_tex: texture_2d<f32>;
@group(0) @binding(4)
var reticle_sampler: sampler;

struct VertexInput {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) tangent: vec4<f32>,
};

struct VertexOutput {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) cam_pos: vec3<f32>,
    @location(1) cam_normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
};

@vertex
fn vs_main(in: VertexInput) -> VertexOutput {
    let cam_pos = (optic.model_cam * vec4<f32>(in.position, 1.0)).xyz;
    var out: VertexOutput;
    out.clip_position = optic.vm_proj * vec4<f32>(cam_pos, 1.0);
    out.cam_pos = cam_pos;
    out.cam_normal = normalize((optic.model_cam * vec4<f32>(in.normal, 0.0)).xyz);
    out.uv = in.uv;
    return out;
}

// Signed distance to a line segment between a and b.
fn sd_segment(p: vec2<f32>, a: vec2<f32>, b: vec2<f32>) -> f32 {
    let pa = p - a;
    let ba = b - a;
    let h = clamp(dot(pa, ba) / max(dot(ba, ba), 1e-8), 0.0, 1.0);
    return length(pa - ba * h);
}

// Anti-aliased coverage for a signed distance `d` (negative = inside) with pixel width `px`.
fn aa_fill(d: f32, px: f32) -> f32 {
    return 1.0 - smoothstep(-px * 0.65, px * 0.65, d);
}

// Analytical + custom reticle evaluator.
// Returns vec4(etched_alpha, illuminated_alpha, custom_rgb_r_or_0, ...) -> actually:
//   x = etched black ink coverage [0, 1]
//   y = illuminated coverage [0, 1]
// Custom texture color is sampled separately outside branching for clean tinting.
fn eval_analytical_reticle(c: vec2<f32>, kind: u32, px: f32) -> vec2<f32> {
    let r = length(c);
    var etched = 0.0;
    var illum = 0.0;

    if (kind == 0u) {
        // Dot: crisp 2-MOA glowing dot.
        let radius = max(0.055, px * 1.4);
        illum = aa_fill(r - radius, px);
    } else if (kind == 1u) {
        // CircleDot: EOTech-style 65-MOA ring + 4 cardinal ticks + fine center dot.
        let dot_r = max(0.038, px * 1.2);
        let ring_r = 0.56;
        let ring_w = max(0.020, px * 0.9);
        var d = min(r - dot_r, abs(r - ring_r) - ring_w);
        let tick_w = max(0.018, px * 0.85);
        d = min(d, sd_segment(c, vec2<f32>(0.0, ring_r - 0.07), vec2<f32>(0.0, ring_r + 0.13)) - tick_w);
        d = min(d, sd_segment(c, vec2<f32>(0.0, -ring_r + 0.07), vec2<f32>(0.0, -ring_r - 0.13)) - tick_w);
        d = min(d, sd_segment(c, vec2<f32>(ring_r - 0.07, 0.0), vec2<f32>(ring_r + 0.13, 0.0)) - tick_w);
        d = min(d, sd_segment(c, vec2<f32>(-ring_r + 0.07, 0.0), vec2<f32>(-ring_r - 0.13, 0.0)) - tick_w);
        illum = aa_fill(d, px);
    } else if (kind == 2u) {
        // ChevronBdc: ACOG-style illuminated chevron apex at (0,0) + crisp etched BDC stadia.
        // Stroke widths are fwidth-clamped so zoom never bloats lines or chevron arms.
        let chev_w = clamp(0.011, px * 0.75, px * 1.45);
        let left_arm = sd_segment(c, vec2<f32>(0.0, 0.0), vec2<f32>(-0.13, -0.13)) - chev_w;
        let right_arm = sd_segment(c, vec2<f32>(0.0, 0.0), vec2<f32>(0.13, -0.13)) - chev_w;
        illum = aa_fill(min(left_arm, right_arm), px);

        let fine = clamp(0.0035, px * 0.48, px * 0.75);
        let heavy = clamp(0.016, px * 1.20, px * 2.0);
        var de = sd_segment(c, vec2<f32>(0.0, -0.17), vec2<f32>(0.0, -1.35)) - fine;
        // Horizontal range-finding BDC ticks narrowing with distance.
        de = min(de, sd_segment(c, vec2<f32>(-0.18, -0.34), vec2<f32>(0.18, -0.34)) - fine);
        de = min(de, sd_segment(c, vec2<f32>(-0.14, -0.52), vec2<f32>(0.14, -0.52)) - fine);
        de = min(de, sd_segment(c, vec2<f32>(-0.11, -0.72), vec2<f32>(0.11, -0.72)) - fine);
        de = min(de, sd_segment(c, vec2<f32>(-0.085, -0.94), vec2<f32>(0.085, -0.94)) - fine);
        // Outer horizontal stadia wings with tapered heavy outer bars extending to the rim.
        let wing_w = mix(fine, heavy, clamp((abs(c.x) - 1.25) / 0.20, 0.0, 1.0));
        de = min(de, sd_segment(c, vec2<f32>(-100.0, 0.0), vec2<f32>(-0.32, 0.0)) - wing_w);
        de = min(de, sd_segment(c, vec2<f32>(0.32, 0.0), vec2<f32>(100.0, 0.0)) - wing_w);
        etched = aa_fill(de, px);
    } else if (kind == 3u) {
        // MilCrosshair: precision FFP/SFP etched crosshair + mil hash marks +
        // tapered outer duplex posts + crisp illuminated pinpoint center dot.
        // All etched stroke widths and the pinpoint center dot are fwidth-clamped
        // so high magnification (6x FFP or SFP) stays razor-sharp and never bloats.
        let fine = clamp(0.0032, px * 0.48, px * 0.72);
        let heavy = clamp(0.016, px * 1.25, px * 2.1);
        let dot_r = clamp(0.014, px * 1.20, px * 1.95);
        let gap = max(dot_r * 2.15, px * 2.8);

        // Full-span thin crosshairs reaching cleanly into the dark scope bezel,
        // with tapered heavy outer duplex posts on left, right, and bottom
        // (upper stadia stays hair-thin for an unobstructed upper field of view).
        let post_start = 2.20;
        let post_taper = 0.25;
        let h_w = mix(fine, heavy, clamp((abs(c.x) - post_start) / post_taper, 0.0, 1.0));
        let v_w = mix(fine, heavy, clamp((-c.y - post_start) / post_taper, 0.0, 1.0));
        var de = sd_segment(c, vec2<f32>(-100.0, 0.0), vec2<f32>(-gap, 0.0)) - h_w;
        de = min(de, sd_segment(c, vec2<f32>(gap, 0.0), vec2<f32>(100.0, 0.0)) - h_w);
        de = min(de, sd_segment(c, vec2<f32>(0.0, -100.0), vec2<f32>(0.0, -gap)) - v_w);
        de = min(de, sd_segment(c, vec2<f32>(0.0, gap), vec2<f32>(0.0, 100.0)) - fine);

        // Fine alternating half-mil / full-mil hash marks along both axes.
        let step = 0.25;
        let tick_max = 2.00;
        let h_minor = max(0.042, min(px * 2.0, 0.08));
        let h_major = max(0.075, min(px * 3.5, 0.13));
        if (abs(c.x) >= 0.16 && abs(c.x) <= tick_max + 0.08 && abs(c.y) <= h_major + px * 2.0) {
            let k = clamp(round(c.x / step), -8.0, 8.0);
            if (k != 0.0) {
                let odd = abs(k - 2.0 * floor(k * 0.5)) > 0.25;
                let h = select(h_major, h_minor, odd);
                de = min(de, sd_segment(c, vec2<f32>(k * step, -h), vec2<f32>(k * step, h)) - fine);
            }
        }
        if (abs(c.y) >= 0.16 && abs(c.y) <= tick_max + 0.08 && abs(c.x) <= h_major + px * 2.0) {
            let k = clamp(round(c.y / step), -8.0, 8.0);
            if (k != 0.0) {
                let odd = abs(k - 2.0 * floor(k * 0.5)) > 0.25;
                let w = select(h_major, h_minor, odd);
                de = min(de, sd_segment(c, vec2<f32>(-w, k * step), vec2<f32>(w, k * step)) - fine);
            }
        }
        etched = aa_fill(de, px);

        // Crisp daylight-bright illuminated pinpoint center aiming dot.
        illum = aa_fill(r - dot_r, px);
    }

    return vec2<f32>(etched, illum);
}

@fragment
fn fs_optic(in: VertexOutput) -> @location(0) vec4<f32> {
    let center = optic.optic_center_kfov.xyz;
    let k_fov = optic.optic_center_kfov.w;
    let right = optic.optic_right.xyz;
    let up = optic.optic_up.xyz;
    let fwd = optic.optic_forward.xyz;

    let rel = in.cam_pos - center;
    let p_loc = vec2<f32>(dot(rel, right), dot(rel, up));
    let lens_radius = max(optic.lens_params.x, 1e-5);
    let r_norm = length(p_loc) / lens_radius;

    // World-equivalent view ray from eye (0,0,0) through this pixel, accounting
    // for k_fov = tan(fov_main/2) / tan(fov_vm/2) so 1.0x matches unity scale
    // and collimated angles match true world rotation even when view_model_fov differs.
    let v_world = normalize(vec3<f32>(in.cam_pos.x * k_fov, in.cam_pos.y * k_fov, in.cam_pos.z));
    let v_loc = vec3<f32>(dot(v_world, right), dot(v_world, up), dot(v_world, fwd));
    let ray_tan = v_loc.xy / max(v_loc.z, 1e-4);

    let mode = optic.flags.x;
    let reticle_kind = optic.flags.y;
    let focal_plane = optic.flags.z;
    let is_active = optic.flags.w != 0u;

    let mag = optic.lens_params.y;
    let eye_relief = optic.lens_params.z;
    let exit_pupil = optic.lens_params.w;
    let relief_tol = optic.scope_params.x;
    let distortion = optic.scope_params.y;
    let tan_half_pip = max(optic.scope_params.z, 1e-5);
    let tan_ret = max(tan(optic.scope_params.w), 1e-5);
    let ref_zoom = max(optic.reticle_color_ref.w, 1e-4);

    // Compute distorted angular coordinates & reticle coordinates up front so
    // screen-space derivatives (fwidth) run in uniform control flow!
    let distorted = ray_tan * (1.0 + distortion * r_norm * r_norm);
    var ret_tan = ray_tan;
    if (mode == 1u) {
        // PiP magnified:
        //   FFP (0): world-angle subtensions (distorted / mag) * ref_zoom -> grows with zoom.
        //   SFP (1): apparent lens angle distorted / ref_zoom -> fixed visual size.
        ret_tan = select(distorted / ref_zoom, (distorted / mag) * ref_zoom, focal_plane == 0u);
    } else if (mode == 2u) {
        // FovZoom: main camera is already zoomed by `mag`, so ray_tan is already world angle!
        ret_tan = select(ray_tan * (mag / ref_zoom), ray_tan * ref_zoom, focal_plane == 0u);
    }
    let ret_coord = ret_tan / tan_ret;
    let px = max(
        max(length(vec2<f32>(dpdx(ret_coord.x), dpdy(ret_coord.x))),
            length(vec2<f32>(dpdx(ret_coord.y), dpdy(ret_coord.y)))),
        1e-4,
    );

    // Sample custom reticle texture uniformly (valid in all branches via SampleLevel).
    let custom_uv = ret_coord * vec2<f32>(0.5, -0.5) + vec2<f32>(0.5);
    let custom_in = all(custom_uv >= vec2<f32>(0.0)) && all(custom_uv <= vec2<f32>(1.0));
    let custom_sample = textureSampleLevel(reticle_tex, reticle_sampler, clamp(custom_uv, vec2<f32>(0.0), vec2<f32>(1.0)), 0.0);

    var ret = eval_analytical_reticle(ret_coord, reticle_kind, px);
    var illum_color = optic.reticle_color_ref.rgb;
    if (reticle_kind == 4u) {
        ret = vec2<f32>(0.0, select(0.0, custom_sample.a, custom_in));
        illum_color = custom_sample.rgb * optic.reticle_color_ref.rgb;
    }

    // Subtle Fresnel glass edge reflection (uses camera-space view vector).
    let view_dir = normalize(-in.cam_pos);
    let n = normalize(in.cam_normal);
    let ndotv = clamp(abs(dot(n, view_dir)), 0.0, 1.0);
    let fresnel = pow(1.0 - ndotv, 4.0);

    if (mode == 0u) {
        // ---- Mode 0: Collimated 1x Reflex / Holographic Sight ----
        let tint_rgb = optic.tint.rgb;
        let tint_a = optic.tint.w;
        let glass_a = clamp(tint_a + fresnel * 0.14, 0.0, 0.65);
        let glass_rgb = tint_rgb * glass_a + vec3<f32>(0.05, 0.12, 0.10) * (fresnel * 0.18);
        let dot_hdr = select(vec3<f32>(0.0), illum_color * ret.y, is_active);
        // Premultiplied alpha: background shines through (1 - glass_a), while
        // glowing HDR reticle adds directly on top without darkening the world!
        return vec4<f32>(glass_rgb + dot_hdr, glass_a);
    }

    // ---- Modes 1 & 2: Magnified Scope Ocular Lens ----
    if (r_norm > 1.0) {
        discard;
    }

    // Eye position relative to optic center in optic local coordinates.
    // Eye is at (0,0,0) in camera space, so `to_eye = -center`.
    let to_eye = -center;
    let eye_xy = vec2<f32>(dot(to_eye, right), dot(to_eye, up));
    let eye_z = dot(to_eye, -fwd); // positive behind the ocular lens
    let axial_err = abs(eye_z - eye_relief) / max(relief_tol, 1e-4);

    // Physical exit-pupil scope shadow: shifts toward eye_xy (opposite the
    // lens displacement) so moving the scope right darkens the right rim,
    // and narrows smoothly as eye moves away from nominal eye relief.
    let pupil_center = eye_xy * 1.4;
    let r_vis = lens_radius * clamp(1.12 - 0.65 * axial_err, 0.0, 1.15);
    let pupil_dist = length(p_loc - pupil_center);
    let edge_soft = max(exit_pupil, 0.0015);
    var shadow = 1.0 - smoothstep(r_vis - edge_soft, r_vis, pupil_dist);
    shadow *= 1.0 - smoothstep(0.93, 1.0, r_norm);
    if (!is_active) {
        shadow = 0.0;
    }

    let rim_sheen = vec3<f32>(0.012, 0.022, 0.020) * (1.0 - shadow * 0.75)
        + vec3<f32>(0.03, 0.07, 0.06) * (fresnel * 0.12);

    if (mode == 1u) {
        // ---- Mode 1: Picture-in-Picture HDR World Texture ----
        let pip_tan = distorted / max(mag, 1.0);
        let pip_uv = vec2<f32>(0.5) + vec2<f32>(pip_tan.x, -pip_tan.y) / (2.0 * tan_half_pip);
        let in_pip = all(pip_uv >= vec2<f32>(0.0)) && all(pip_uv <= vec2<f32>(1.0));
        let sampled = textureSampleLevel(
            pip_tex,
            pip_sampler,
            clamp(pip_uv, vec2<f32>(0.0), vec2<f32>(1.0)),
            0.0,
        ).rgb;
        let world_hdr = select(vec3<f32>(0.0), sampled, in_pip);
        let scope_hdr = world_hdr * (1.0 - ret.x) + illum_color * ret.y;
        let final_hdr = scope_hdr * shadow + rim_sheen;
        return vec4<f32>(final_hdr, 1.0);
    }

    // ---- Mode 2: Single-Pass FOV-Zoom Fallback ----
    // Transparent where shadow==1 and etched==0, black where shadow==0 or etched==1,
    // with additive HDR illumination on the reticle!
    let clear = shadow * (1.0 - ret.x);
    let alpha = clamp(1.0 - clear + fresnel * 0.08, 0.0, 1.0);
    let rgb = illum_color * (ret.y * shadow) + rim_sheen * (1.0 - clear);
    return vec4<f32>(rgb, alpha);
}
