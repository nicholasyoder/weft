// ---------------------------------------------------------------------------
// water_waves.wgsl — a body of water's numbers and its waves (ADR-0111).
// gpu/water.rs writes `Water`; `wave_height` is engine-types' `WaterSurface`
// over again, which bodies float on.
// ---------------------------------------------------------------------------

struct Water {
    view_proj: mat4x4<f32>,
    // Into the world as seen from the camera: its origin is there.
    inverse_view_proj: mat4x4<f32>,
    // xyz: the camera. w: how wide a pixel is a metre away.
    eye: vec4<f32>,
    // xyz: the middle of the surface at rest. w: the height of the bed.
    center: vec4<f32>,
    // xy: half the size along x and z. z: the finest cells' size. w: the
    // farthest the waves go from rest.
    extent: vec4<f32>,
    // Each wave: xy radians a metre along x and z, z its amplitude, w its
    // phase now.
    waves: array<vec4<f32>, 8>,
    // The same of what's too small to float anything.
    chops: array<vec4<f32>, 12>,
    // rgb: how much a metre absorbs. w: the index of refraction.
    absorb: vec4<f32>,
    // rgb: the color it scatters. w: how much a metre scatters.
    scatter: vec4<f32>,
    // x: metres deep where the shore's foam ends. y: crests' foam. z: how
    // much of the screen it reflects. w: caustics.
    look: vec4<f32>,
    // x: roughness. y: the steepest its waves could add up to. zw: how far
    // its patterns have drifted, metres.
    more: vec4<f32>,
    // xy: the first ripple cell's place, metres. z: a cell's size. w: how
    // many on a side, 0 for none.
    ripples: vec4<f32>,
    // xyz: toward the sun, and w: its index among the lights, -1 for none.
    sun: vec4<f32>,
};

@group(0) @binding(4)
var<uniform> water: Water;

// The height over rest of the waves at `p`, those shorter than the mesh
// around it can carry left out: `cell` is how far apart its points are.
fn wave_height(p: vec2<f32>, cell: f32) -> f32 {
    var height = 0.0;
    for (var i = 0; i < 8; i++) {
        let w = water.waves[i];
        let c = cos(dot(w.xy, p) + w.w);
        let k = length(w.xy);
        // cos 2θ, of Stokes' second order.
        let h = w.z * (c + 0.5 * k * w.z * (2.0 * c * c - 1.0));
        height += h * (1.0 - smoothstep(0.9, 2.2, k * cell));
    }
    return height;
}
