// ---------------------------------------------------------------------------
// clusters.wgsl — which lights and decals reach each part of the view
// (ADR-0109). The view is cut into clusters, tiles of the screen by slices
// of depth, and each gets one bit per light and one per decal. A fragment
// then walks only its cluster's bits, in list order, so its sums are those
// of a loop over the whole list: what's left out would have added zero.
//
// One invocation writes one cluster whole, so nothing is atomic, and the
// bits always fit, so nothing overflows.
// ---------------------------------------------------------------------------

struct GpuLight {
    pos_or_dir: vec4<f32>,
    color_intensity: vec4<f32>,
    range: vec4<f32>,
    spot_dir: vec4<f32>,
};

// `GpuDecal` in pbr_fragment.wgsl: only its rows and its sphere are read.
struct GpuDecal {
    x: vec4<f32>,
    y: vec4<f32>,
    z: vec4<f32>,
    sphere: vec4<f32>,
    rest: array<vec4<f32>, 7>,
};

struct Params {
    // xyz: the camera's position. w: tan(half the view's width).
    eye: vec4<f32>,
    // xyz: the camera's right, up and forward; w of `right`:
    // tan(half its height).
    right: vec4<f32>,
    up: vec4<f32>,
    forward: vec4<f32>,
    // Clusters across, up and deep, and the words each takes.
    grid: vec4<u32>,
    // x: lights. y: decals. z: the lights' words in a cluster.
    counts: vec4<u32>,
    // xy: the scale and bias that take log2(depth) to a slice. z: how far
    // anything reaches.
    slices: vec4<f32>,
};

@group(0) @binding(0)
var<uniform> params: Params;
@group(0) @binding(1)
var<storage, read> lights: array<GpuLight>;
@group(0) @binding(2)
var<storage, read> decals: array<GpuDecal>;
@group(0) @binding(3)
var<storage, read_write> clusters: array<u32>;

// A cluster in the camera's space (right, up, forward): the box around it.
struct Bounds {
    center: vec3<f32>,
    half: vec3<f32>,
};

fn slice_depth(k: f32) -> f32 {
    return exp2((k - params.slices.y) / params.slices.x);
}

fn bounds_of(cell: vec3<u32>) -> Bounds {
    let last = params.grid.z - 1u;
    var near = 0.0;
    if (cell.z > 0u) {
        near = slice_depth(f32(cell.z)) * 0.999;
    }
    var far = params.slices.z * 2.0;
    if (cell.z < last) {
        far = slice_depth(f32(cell.z + 1u)) * 1.001;
    }
    let tan_half = vec2<f32>(params.eye.w, params.right.w);
    let grid = vec2<f32>(params.grid.xy);
    // Row 0 is the top of the screen.
    let u = vec2<f32>(f32(cell.x), grid.y - 1.0 - f32(cell.y));
    let low = (u / grid * 2.0 - 1.0) * tan_half;
    let high = ((u + 1.0) / grid * 2.0 - 1.0) * tan_half;
    let a = min(low * near, low * far);
    let b = max(high * near, high * far);
    let least = vec3<f32>(a, near);
    let most = vec3<f32>(b, far);
    return Bounds((least + most) * 0.5, (most - least) * 0.5 + 1e-3);
}

fn to_view(p: vec3<f32>) -> vec3<f32> {
    return vec3<f32>(
        dot(p, params.right.xyz), dot(p, params.up.xyz), dot(p, params.forward.xyz)
    );
}

fn sphere_reaches(b: Bounds, center: vec3<f32>, radius: f32) -> bool {
    let d = max(abs(center - b.center) - b.half, vec3<f32>(0.0));
    return dot(d, d) <= radius * radius;
}

fn light_reaches(light: GpuLight, b: Bounds) -> bool {
    if (light.pos_or_dir.w < 0.5) {
        return true;
    }
    let center = to_view(light.pos_or_dir.xyz - params.eye.xyz);
    if (!sphere_reaches(b, center, light.range.x)) {
        return false;
    }
    if (light.pos_or_dir.w > 1.5) {
        // A spot's cone against the cluster's sphere. `range.yz` is
        // 1 / (cos inner - cos outer) and -cos outer times it.
        let cos_outer = -light.range.z / light.range.y;
        if (cos_outer > 0.0) {
            let sin_outer = sqrt(max(1.0 - cos_outer * cos_outer, 0.0));
            let v = b.center - center;
            let along = dot(v, to_view(light.spot_dir.xyz));
            let aside = sqrt(max(dot(v, v) - along * along, 0.0));
            let radius = length(b.half) + 1e-3;
            if (aside * cos_outer - along * sin_outer > radius || along < -radius) {
                return false;
            }
        }
    }
    return true;
}

// Whether the cluster lies past one side of the decal's box.
fn beside(row: vec4<f32>, b: Bounds, center: vec3<f32>) -> bool {
    let half = dot(abs(to_view(row.xyz)), b.half);
    return abs(dot(row.xyz, center) + row.w) > 1.0 + half;
}

fn decal_reaches(i: u32, b: Bounds, center: vec3<f32>) -> bool {
    let sphere = decals[i].sphere;
    return sphere_reaches(b, to_view(sphere.xyz - params.eye.xyz), sphere.w)
        && !beside(decals[i].x, b, center)
        && !beside(decals[i].y, b, center)
        && !beside(decals[i].z, b, center);
}

@compute @workgroup_size(64)
fn fill(@builtin(global_invocation_id) id: vec3<u32>) {
    let grid = params.grid;
    let index = id.x;
    if (index >= grid.x * grid.y * grid.z) {
        return;
    }
    let b = bounds_of(vec3<u32>(index % grid.x, index / grid.x % grid.y, index / (grid.x * grid.y)));
    let base = index * grid.w;
    // The first and one past the last word with a bit set, lights' then
    // decals', a byte each: what a fragment walks.
    var head = 0u;
    var first = 255u;
    var end = 0u;
    for (var w = 0u; w * 32u < params.counts.x; w++) {
        var bits = 0u;
        for (var k = 0u; k < 32u && w * 32u + k < params.counts.x; k++) {
            if (light_reaches(lights[w * 32u + k], b)) {
                bits |= 1u << k;
            }
        }
        clusters[base + 1u + w] = bits;
        if (bits != 0u) {
            first = min(first, w);
            end = w + 1u;
        }
    }
    head = min(first, end) | (end << 8u);
    first = 255u;
    end = 0u;
    let center = params.eye.xyz + params.right.xyz * b.center.x + params.up.xyz * b.center.y
        + params.forward.xyz * b.center.z;
    for (var w = 0u; w * 32u < params.counts.y; w++) {
        var bits = 0u;
        for (var k = 0u; k < 32u && w * 32u + k < params.counts.y; k++) {
            if (decal_reaches(w * 32u + k, b, center)) {
                bits |= 1u << k;
            }
        }
        clusters[base + 1u + params.counts.z + w] = bits;
        if (bits != 0u) {
            first = min(first, w);
            end = w + 1u;
        }
    }
    head |= (min(first, end) << 16u) | (end << 24u);
    clusters[base] = head;
}
