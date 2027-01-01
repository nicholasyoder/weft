// Which tiles of the nested grids are drawn: those with water in them, in
// view, that no finer grid covers.

struct Tiles {
    planes: array<vec4<f32>, 6>,
    // Each grid's: low x and z, metres a cell, cells on a side.
    grids: array<vec4<f32>, 5>,
    // Where the camera is along x and z.
    eye: vec4<f32>,
};

// How far off a grid's own mesh is drawn, in its cells: past that they're
// smaller than what a pixel needs, and the next coarser one's do. What's
// seen there is still the finest grid's: the mesh only carries it.
const REACH: f32 = 60.0;

@group(0) @binding(0) var<uniform> p: Tiles;
@group(0) @binding(1) var heights: texture_2d_array<f32>;
@group(0) @binding(2) var flows: texture_2d_array<f32>;
@group(0) @binding(3) var<storage, read_write> list: array<u32>;
@group(0) @binding(4) var<storage, read_write> args: array<atomic<u32>, 25>;

const TILE: i32 = 8;

@compute @workgroup_size(8, 8)
fn pick(@builtin(global_invocation_id) id: vec3<u32>) {
    let layer = i32(id.z);
    let grid = p.grids[layer];
    let n = i32(grid.w);
    let first = vec2<i32>(id.xy) * TILE;
    if (any(first + TILE >= vec2<i32>(n))) {
        return;
    }
    let low = grid.xy + vec2<f32>(first) * grid.z;
    let high = low + f32(TILE + 1) * grid.z;
    let off = max(max(low - p.eye.xy, p.eye.xy - high), vec2<f32>(0.0));
    if (layer < 3 && p.grids[layer + 1].w > 0.0 && length(off) > REACH * grid.z) {
        return;
    }
    if (layer > 0) {
        // The settled water's is the last there is.
        var inner = layer - 1;
        while (inner > 0 && p.grids[inner].w == 0.0) {
            inner--;
        }
        let finer = p.grids[inner];
        let in_low = finer.xy + 3.0 * finer.z;
        let in_high = finer.xy + (finer.w - 10.0) * finer.z;
        let corner = max(abs(low - p.eye.xy), abs(high - p.eye.xy));
        // The last grid before the settled water has no reach of its own.
        let near = layer == 4 || length(corner) < REACH * finer.z;
        if (finer.w > 0.0 && near && all(low > in_low) && all(high < in_high)) {
            return;
        }
    }
    var wet = false;
    var bottom = 1e9;
    var top = -1e9;
    for (var y = 0; y <= TILE; y++) {
        for (var x = 0; x <= TILE; x++) {
            let c = min(first + vec2<i32>(x, y), vec2<i32>(n - 1));
            if (textureLoad(flows, c, layer, 0).w > 0.1) {
                wet = true;
                let h = textureLoad(heights, c, layer, 0).r;
                bottom = min(bottom, h);
                top = max(top, h);
            }
        }
    }
    if (!wet) {
        return;
    }
    let lo = vec3<f32>(low.x, bottom - 0.5, low.y);
    let hi = vec3<f32>(high.x, top + 0.5, high.y);
    for (var k = 0; k < 6; k++) {
        let q = p.planes[k];
        let far = select(lo, hi, q.xyz > vec3<f32>(0.0));
        if (dot(q.xyz, far) + q.w < 0.0) {
            return;
        }
    }
    // A list a grid: what order a grid's own tiles are in shows nowhere.
    let at = atomicAdd(&args[id.z * 5u + 1u], 1u);
    list[id.z * 4096u + at] = (id.y << 8u) | id.x;
}
