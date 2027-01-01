// ---------------------------------------------------------------------------
// river_publish.wgsl — what river_sim.wgsl found, as textures the surface
// reads, a layer a grid, and which tiles of them have any water to draw.
// ---------------------------------------------------------------------------

struct Layer {
    // x: the layer. y: cells on a side. z: source cells to a side of one.
    info: vec4<i32>,
    // x: metres a cell.
    step: vec4<f32>,
};

@group(0) @binding(0) var<uniform> p: Layer;
@group(0) @binding(1) var<storage, read> a: array<vec4<f32>>;
@group(0) @binding(2) var<storage, read> foam: array<vec2<f32>>;
@group(0) @binding(3) var heights: texture_storage_2d_array<r32float, write>;
@group(0) @binding(4) var looks: texture_storage_2d_array<rgba16float, write>;
@group(0) @binding(5) var flows: texture_storage_2d_array<rgba16float, write>;

const DRY: f32 = 0.004;

fn at(c: vec2<i32>) -> vec4<f32> {
    let k = clamp(c, vec2<i32>(0), vec2<i32>(p.info.y - 1)) * p.info.z;
    return a[k.y * p.info.y * p.info.z + k.x];
}

fn ground(w: f32) -> f32 {
    return select(w, w - 1000.0, w > 500.0);
}

fn level(s: vec4<f32>, otherwise: f32) -> f32 {
    return select(otherwise, s.x + ground(s.w), s.x > DRY);
}

const NEAR = array<vec2<i32>, 8>(
    vec2<i32>(1, 0), vec2<i32>(-1, 0), vec2<i32>(0, 1), vec2<i32>(0, -1),
    vec2<i32>(1, 1), vec2<i32>(-1, 1), vec2<i32>(1, -1), vec2<i32>(-1, -1)
);

@compute @workgroup_size(8, 8)
fn publish(@builtin(global_invocation_id) id: vec3<u32>) {
    let c = vec2<i32>(id.xy);
    let s = at(c);
    let bed = ground(s.w);
    var height = bed + s.x;
    var wet = 1.0;
    if (s.x <= DRY) {
        // The surface goes on a little under what stands out of it.
        wet = 0.0;
        var sum = 0.0;
        var n = 0.0;
        for (var k = 0; k < 8; k++) {
            let t = at(c + NEAR[k]);
            if (t.x > DRY) {
                sum += t.x + ground(t.w);
                n += 1.0;
            }
        }
        height = bed - 0.4;
        if (n > 0.0) {
            height = min(sum / n, bed - 0.015);
            wet = 0.5;
        } else {
            textureStore(heights, c, p.info.x, vec4<f32>(height, 0.0, 0.0, 0.0));
            textureStore(looks, c, p.info.x, vec4<f32>(0.0));
            textureStore(flows, c, p.info.x, vec4<f32>(0.0));
            return;
        }
    }
    if (s.x > DRY) {
        // A tongue of it up a stone, a cell or two wide, isn't a spike: it
        // ends where the water beside it does.
        var low = 0.0;
        var beside = 0.0;
        var n = 0.0;
        for (var k = 0; k < 8; k++) {
            let t = at(c + NEAR[k]);
            if (t.x > 0.03) {
                n += 1.0;
                if (t.x + ground(t.w) < bed) {
                    low += 1.0;
                    beside += t.x + ground(t.w);
                }
            }
        }
        if ((n < 5.0 && low > 0.0) || (s.x < 0.04 && low > 1.0)) {
            height = min(beside / max(low, 1.0), bed - 0.015);
            wet = 0.5;
        }
    }
    let e = at(c + vec2<i32>(1, 0));
    let w = at(c - vec2<i32>(1, 0));
    let u = at(c + vec2<i32>(0, 1));
    let d = at(c - vec2<i32>(0, 1));
    let own = bed + s.x;
    var slope = vec2<f32>(0.0);
    if (s.x > DRY) {
        slope = vec2<f32>(level(e, own) - level(w, own), level(u, own) - level(d, own))
            / (2.0 * p.step.x);
    }
    let k = clamp(c, vec2<i32>(0), vec2<i32>(p.info.y - 1)) * p.info.z;
    let f = foam[k.y * p.info.y * p.info.z + k.x];
    let v = 0.5 * vec2<f32>(s.y + w.y, s.z + d.z);
    textureStore(heights, c, p.info.x, vec4<f32>(height, 0.0, 0.0, 0.0));
    textureStore(looks, c, p.info.x, vec4<f32>(slope, f));
    textureStore(flows, c, p.info.x, vec4<f32>(v, s.x, wet));
}
