// Additive particle billboards (ADR-0039). Drawn last in the main HDR pass,
// after the opaque meshes and the sky, with depth test `Less` and no depth
// write, blended `One + One` into the color (alpha untouched) — so they're
// hidden behind solid geometry, need no sorting, and their radiance reaches
// bloom and tone mapping like any other surface. One instance per particle;
// six vertices per instance make its camera-facing quad.

struct ParticleFrame {
    view_proj: mat4x4<f32>,
    // The camera's world-space right and up vectors (w unused): each quad
    // lies in the view plane, so it faces the camera.
    right: vec4<f32>,
    up: vec4<f32>,
    // Distance haze (ADR-0071), as the lighting uniform's `haze` and
    // `haze_origin`: x the extinction per metre at the camera's height,
    // y its height falloff, z its start distance, w 1 with haze (read
    // only with the `HAZE` override); the camera's position.
    haze: vec4<f32>,
    haze_origin: vec4<f32>,
};

@group(0) @binding(0)
var<uniform> frame: ParticleFrame;
@group(0) @binding(1)
var sprite: texture_2d<f32>;
@group(0) @binding(2)
var sprite_sampler: sampler;

struct Instance {
    // xyz: world-space center. w: width in meters.
    @location(0) center_size: vec4<f32>,
    // rgb: linear radiance. w: 1 when the emitter has a sprite texture,
    // 0 for the procedural soft disc.
    @location(1) color_textured: vec4<f32>,
};

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    // -1..1 across the quad, +y up.
    @location(0) corner: vec2<f32>,
    @location(1) @interpolate(flat) color_textured: vec4<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) index: u32, instance: Instance) -> VertexOutput {
    // Two triangles: (0, 1, 2) and (0, 2, 3) of the corners
    // (-1,-1), (1,-1), (1,1), (-1,1).
    let x = select(-1.0, 1.0, index == 1u || index == 2u || index == 4u);
    let y = select(-1.0, 1.0, index == 2u || index == 4u || index == 5u);
    let half_size = 0.5 * instance.center_size.w;
    let world = instance.center_size.xyz
        + (frame.right.xyz * x + frame.up.xyz * y) * half_size;
    var out: VertexOutput;
    out.position = frame.view_proj * vec4<f32>(world, 1.0);
    out.corner = vec2<f32>(x, y);
    out.color_textured = vec4<f32>(
        instance.color_textured.rgb * particle_haze(instance.center_size.xyz),
        instance.color_textured.w,
    );
    return out;
}

// Whether this pipeline draws haze, as in pbr_fragment.wgsl.
override HAZE: bool = false;

// The share of a particle's light that reaches the camera through the
// haze (ADR-0071), at its center: `apply_haze`'s transmittance in
// pbr_fragment.wgsl, the same arithmetic. Particles add light, so the
// haze dims it and adds nothing: its own inscatter belongs to the surface
// behind.
fn particle_haze(center: vec3<f32>) -> f32 {
    if (!HAZE) {
        return 1.0;
    }
    let ray = center - frame.haze_origin.xyz;
    let distance = length(ray);
    if (distance <= frame.haze.z) {
        return 1.0;
    }
    let v = ray / distance;
    let travel = distance - frame.haze.z;
    let sigma = frame.haze.x * exp(clamp(-frame.haze.y * v.y * frame.haze.z, -80.0, 80.0));
    let x = clamp(frame.haze.y * v.y * travel, -80.0, 80.0);
    var climb = 1.0 - x * (0.5 - x / 6.0);
    if (abs(x) > 0.01) {
        climb = (1.0 - exp(-x)) / x;
    }
    return exp(-sigma * travel * climb);
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    // Sampled unconditionally (an untextured emitter binds 1x1 white), so
    // the sample stays in uniform control flow.
    let uv = vec2<f32>(0.5 + 0.5 * in.corner.x, 0.5 - 0.5 * in.corner.y);
    let texel = textureSample(sprite, sprite_sampler, uv);
    // A smooth round falloff, 1 at the center and 0 (with zero slope) at
    // the quad's inscribed circle.
    let r2 = dot(in.corner, in.corner);
    let soft = max(1.0 - r2, 0.0);
    let procedural = vec3<f32>(soft * soft);
    let mask = select(procedural, texel.rgb * texel.a, in.color_textured.w > 0.5);
    return vec4<f32>(in.color_textured.rgb * mask, 0.0);
}
