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
    // xy: how fast all of it goes along x and z, m/s. z: how many streams
    // run into it. w: 1 if any of it goes anywhere.
    flow: vec4<f32>,
    // The two phases of what the flow carries (ADR-0113): xy how far each
    // is through its turn, 0 to 1, and zw which turn it's in.
    phases: vec4<f32>,
    // Each stream's mouth, engine-types' `Mouth`: where and which way, then
    // its speed, width and plunge.
    mouths: array<vec4<f32>, 8>,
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

// Seconds a phase carries what it shows before it starts again.
const FLOW_TURN: f32 = 2.4;

// How fast the water at `p` goes, m/s: engine-physics' `Water::flow`.
fn water_flow(p: vec2<f32>) -> vec2<f32> {
    var sum = water.flow.xy;
    for (var i = 0; i < i32(water.flow.z); i++) {
        let m = water.mouths[2 * i];
        let n = water.mouths[2 * i + 1];
        let off = p - m.xy;
        let along = dot(off, m.zw);
        let side = vec2<f32>(-m.w, m.z);
        let half_width = n.y * 0.5;
        let spread = half_width + 0.22 * max(along, 0.0);
        let q = dot(off, side) / spread;
        let t = clamp((along + half_width) / n.y, 0.0, 1.0);
        let strength = n.x * t * t * (3.0 - 2.0 * t) * exp(-q * q)
            * sqrt(half_width / spread) * exp(-max(along, 0.0) / (7.0 * n.y));
        sum += (m.zw + side * clamp(q * (0.22 + 0.5 * n.z), -1.0, 1.0)) * strength;
    }
    return sum;
}

// A pattern a flow carries is drawn twice, half a turn apart, each slid by
// the flow since the middle of its turn and shown most there and not at
// all where it starts again: so it's never drawn out by more than a turn's
// flow, and never jumps. What to slide phase `i` by, for what goes at
// `flow`, and in w how much of it shows; z is a number of this turn's own,
// so that the same ripple isn't seen again and again.
fn flow_phase(i: i32, flow: vec2<f32>) -> vec4<f32> {
    let through = select(water.phases.x, water.phases.y, i == 1);
    let turn = select(water.phases.z, water.phases.w, i == 1);
    return vec4<f32>(flow * ((through - 0.5) * FLOW_TURN), turn, 1.0 - abs(2.0 * through - 1.0));
}
