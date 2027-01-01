// Impostors in the main pass (ADR-0069). Appended to the static mesh module
// (shader.wgsl + pbr_fragment.wgsl), after impostor_common.wgsl.
//
// A card through the sphere's centre faces the camera; each fragment finds
// its point on the card, blends the four baked views nearest the view
// direction (bilinearly on the grid, each projecting the point into its
// own view), weighted by their coverage, and lights the result: albedo,
// a mesh-space normal moved into the world, the baked visibility,
// and a position pushed off the card by the baked depth, so the sun's
// shadow falls on the far side.
// Coverage and the level's crossfade both become sample masks.

struct ImpostorVertex {
    @builtin(position) clip_position: vec4<f32>,
    // The card's corner, -1 to 1 along its right and up.
    @location(0) corner: vec2<f32>,
    // Toward the camera, in the instance's own space.
    @location(1) @interpolate(flat) dir: vec3<f32>,
    // The instance's model matrix, columns, and the sphere's centre.
    @location(2) @interpolate(flat) x_axis: vec3<f32>,
    @location(3) @interpolate(flat) y_axis: vec3<f32>,
    @location(4) @interpolate(flat) z_axis: vec3<f32>,
    @location(5) @interpolate(flat) center: vec3<f32>,
    @location(6) @interpolate(flat) fade: u32,
    // How far the wind moved the card here (ADR-0082), so its surface
    // is lit and shadowed where it's drawn.
    @location(7) sway: vec3<f32>,
};

@vertex
fn vs_impostor(in: VertexInput) -> ImpostorVertex {
    let model = instance_model(in.instance);
    let corner = in.uv * 2.0 - 1.0;
    var card = impostor_card(model, normalize(view.camera_pos.xyz - model[3].xyz), corner);
    var out: ImpostorVertex;
    out.sway = vec3<f32>(0.0);
    // The card bends as its mesh would (ADR-0082).
    if (WIND) {
        out.sway = impostor_sway(model, card.world);
        card.world += out.sway;
    }
    out.clip_position = view.view_proj * vec4<f32>(card.world, 1.0);
    out.corner = corner;
    out.dir = card.dir;
    out.x_axis = model[0].xyz;
    out.y_axis = model[1].xyz;
    out.z_axis = model[2].xyz;
    out.center = model[3].xyz;
    out.fade = instance_fade(in.instance);
    return out;
}

@fragment
fn fs_impostor(in: ImpostorVertex) -> CutoutOutput {
    let views = u.material.z;
    let d = normalize(in.dir);
    let right = impostor_right(d);
    let up = cross(d, right);
    let p = right * in.corner.x + up * in.corner.y;
    // The mip whose texels match the card's pixels.
    let tile = f32(textureDimensions(t_color).x) / views;
    let rate = max(fwidth(in.corner.x), fwidth(in.corner.y)) * 0.5 * tile;
    let lod = clamp(log2(max(rate, 1e-6)), 0.0, 4.0);
    let inset = exp2(lod) * 0.5 / tile;
    let g = impostor_grid(d, views);
    let g0 = clamp(floor(g), vec2<f32>(0.0), vec2<f32>(views - 2.0));
    let f = clamp(g - g0, vec2<f32>(0.0), vec2<f32>(1.0));
    var alpha = 0.0;
    var albedo = vec3<f32>(0.0);
    var normal = vec3<f32>(0.0);
    var visibility = 0.0;
    var depth = 0.0;
    for (var k = 0u; k < 4u; k++) {
        let o = vec2<f32>(f32(k & 1u), f32(k >> 1u));
        let w = mix(1.0 - f.x, f.x, o.x) * mix(1.0 - f.y, f.y, o.y);
        let uv = impostor_uv(p, g0 + o, views, inset);
        let c = textureSampleLevel(t_color, s_color, uv, lod);
        let n = textureSampleLevel(t_normal, s_color, uv, lod);
        let a = w * c.a;
        alpha += a;
        albedo += a * c.rgb;
        normal += a * normalize(impostor_normal(n.rg, impostor_view(g0 + o, views)));
        visibility += a * n.b;
        depth += a * (n.a * 2.0 - 1.0);
    }
    let samples = u32(view.camera_pos.w);
    // Coverage as a share of the samples, dithered like the crossfade.
    let pixel = vec2<u32>(in.clip_position.xy);
    let n = f32(samples);
    let kept = u32(clamp(ceil(n * alpha - impostor_bayer(pixel)), 0.0, n));
    var out: CutoutOutput;
    out.mask = ((1u << kept) - 1u) & fade_mask(in.fade, in.clip_position.xy, samples);
    if (out.mask == 0u || alpha <= 0.0) {
        discard;
    }
    albedo = albedo / alpha;
    let m = mat3x3<f32>(in.x_axis, in.y_axis, in.z_axis);
    let n_world = normalize(m * normalize(normal + d * 1e-4));
    var world_position = in.center + m * (p + d * (depth / alpha));
    if (WIND) {
        world_position += in.sway;
    }
    var v_in: VertexOutput;
    v_in.clip_position = in.clip_position;
    if (CLUSTERED) {
        // Where the point it stands for is on screen, not the card's.
        let clip = view.view_proj * vec4<f32>(world_position, 1.0);
        let uv = clip.xy / max(clip.w, 1e-6) * vec2<f32>(0.5, -0.5) + 0.5;
        let size = vec2<f32>(lighting.cluster_grid.xy) / lighting.cluster_scale.xy;
        v_in.clip_position = vec4<f32>(max(uv, vec2<f32>(0.0)) * size, in.clip_position.zw);
    }
    v_in.world_normal = n_world;
    v_in.world_position = world_position;
    v_in.uv = vec2<f32>(0.0);
    v_in.world_tangent = vec4<f32>(1.0, 0.0, 0.0, 1.0);
    v_in.fade = in.fade;
    var s: Surface;
    s.n = n_world;
    s.geometric_normal = n_world;
    s.v = normalize(view.camera_pos.xyz - world_position);
    s.roughness = clamp(u.material.x, 0.045, 1.0);
    s.metallic = 0.0;
    // The baked visibility stands in for the shade the object's own fine
    // detail casts (inner needles), on the sun and the ambient alike.
    s.occlusion = visibility / alpha;
    let radiance = direct_light(v_in, s, albedo) * s.occlusion;
    let ambient = image_based_lighting(
        s.n, s.geometric_normal, s.v, world_position, albedo, s.roughness, 0.0, s.occlusion, 1.0
    );
    if (AMBIENT_OCCLUSION) {
        indirect = ambient;
    }
    out.color = vec4<f32>(apply_haze(ambient + radiance, world_position), 1.0);
    out.indirect = vec4<f32>(indirect, 1.0);
    return out;
}
