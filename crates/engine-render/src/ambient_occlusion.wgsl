// The passes after the first of `ambient_occlusion_common.wgsl`.

@group(0) @binding(1)
var source: texture_2d<f32>;
// The depth in metres for `fs_blur`, the environment's light for `fs_apply`.
@group(0) @binding(2)
var other: texture_2d<f32>;

const PI: f32 = 3.141592653589793;

// Nothing was drawn there.
fn is_sky(z: f32) -> bool {
    return z >= o.far * 0.9999;
}

// One depth for four, for samples far from their pixel: their mean, less
// those well behind the nearest, so a thin thing in front neither
// disappears nor smears into what's behind it.
@fragment
fn fs_depth_level(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let last = vec2<i32>(textureDimensions(source)) - 1;
    let at = vec2<i32>(position.xy) * 2;
    let z = vec4<f32>(
        textureLoad(source, min(at, last), 0).r,
        textureLoad(source, min(at + vec2<i32>(1, 0), last), 0).r,
        textureLoad(source, min(at + vec2<i32>(0, 1), last), 0).r,
        textureLoad(source, min(at + vec2<i32>(1, 1), last), 0).r,
    );
    let nearest = min(min(z.x, z.y), min(z.z, z.w));
    let w = clamp(1.0 - (z - nearest) / o.radius, vec4<f32>(0.0), vec4<f32>(1.0));
    return vec4<f32>(dot(z, w) / (w.x + w.y + w.z + w.w), 0.0, 0.0, 1.0);
}

// Where the surface at `pixel` (its centre, y down) and depth `z` is, from
// the camera: x right, y down, z ahead.
fn position_at(pixel: vec2<f32>, z: f32) -> vec3<f32> {
    return vec3<f32>((pixel - 0.5 * o.size) / o.focal * z, z);
}

fn depth_at(pixel: vec2<i32>) -> f32 {
    let last = vec2<i32>(textureDimensions(source)) - 1;
    return textureLoad(source, clamp(pixel, vec2<i32>(0), last), 0).r;
}

// The surface's step from `center` toward one neighbour or, reversed, away
// from the other: whichever's depth is nearer its own, so an edge's far
// side doesn't tilt it.
fn tangent_at(center: vec3<f32>, pixel: vec2<f32>, axis: vec2<i32>) -> vec3<f32> {
    let at = vec2<i32>(pixel);
    let after = depth_at(at + axis);
    let before = depth_at(at - axis);
    let step = vec2<f32>(axis);
    if (abs(after - center.z) <= abs(before - center.z)) {
        return position_at(pixel + step, after) - center;
    }
    return center - position_at(pixel - step, before);
}

// The visible share of the sky over the surface at a pixel, weighed by its
// cosine: the mean over `slices` planes through the view ray, each holding
// the surface's two horizons, the highest things on either side within
// `radius`.
@fragment
fn fs_occlusion(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let pixel = position.xy;
    let at = vec2<i32>(pixel);
    // A hair nearer, so a surface doesn't hide itself by rounding.
    let z = depth_at(at) * 0.99999;
    // The radius on screen. Within a pixel or so there's nothing to look
    // at: it fades out to no occlusion.
    let reach = o.radius * o.focal / z;
    if (is_sky(z) || reach <= 1.5) {
        return vec4<f32>(1.0);
    }
    let center = position_at(pixel, z);
    let across = tangent_at(center, pixel, vec2<i32>(1, 0));
    let down = tangent_at(center, pixel, vec2<i32>(0, 1));
    let v = normalize(-center);
    // Right cross down points ahead: the surface's normal is toward us.
    let normal = -normalize(cross(across, down));

    // A turn and a start for each pixel of a 4x4 tile (Jimenez), whose
    // mean `fs_blur` takes.
    let turn = (f32((((at.x + at.y) & 3) << 2u) + (at.x & 3)) + 0.5) / 16.0;
    let start = (f32((at.y - at.x) & 3) + 0.5) / 4.0;
    // A sample counts in full within ~0.4 of the radius, and not at all
    // past it.
    let falloff = 1.0 / (0.615 * o.radius);
    let last = vec2<i32>(o.size) - 1;
    var visible = 0.0;
    var open = 0.0;
    for (var slice = 0u; slice < o.slices; slice++) {
        let phi = (f32(slice) + turn) * PI / f32(o.slices);
        let direction = vec2<f32>(cos(phi), sin(phi));
        // The slice's plane holds the view ray and `direction`; the
        // normal's part in it leans `n` from the view ray.
        let d = vec3<f32>(direction, 0.0);
        let along = d - v * dot(d, v);
        let axis = normalize(cross(along, v));
        let projected = normal - axis * dot(normal, axis);
        let weight = max(length(projected), 1e-4);
        let cos_n = clamp(dot(projected, v) / weight, 0.0, 1.0);
        let n = sign(dot(along, projected)) * acos(cos_n);
        // The horizons with nothing in the way: the surface itself.
        let low = vec2<f32>(cos(n + 0.5 * PI), cos(n - 0.5 * PI));
        var horizon = low;
        let jitter = fract(start + f32(slice) * 0.618034);
        for (var i = 0u; i < o.steps; i++) {
            // Closer together near the pixel, the first past its neighbours.
            let s = (f32(i) + jitter) / f32(o.steps);
            let offset = max(s * s * reach, 1.3);
            // Far ones read a coarser level: as much ground, less memory.
            let level = clamp(i32(log2(offset) - 3.3), 0, i32(o.levels) - 1);
            for (var side = 0; side < 2; side++) {
                let to = round(direction * offset * f32(1 - 2 * side));
                let there = at + vec2<i32>(to);
                // Past the frame's edge nothing is known, so nothing hides.
                if (any(there < vec2<i32>(0)) || any(there > last)) {
                    continue;
                }
                let end = vec2<i32>(textureDimensions(source, level)) - 1;
                let depth =
                    textureLoad(source, min(there >> vec2<u32>(u32(level)), end), level).r;
                let delta = position_at(pixel + to, depth) - center;
                let distance = max(length(delta), 1e-5);
                let near = clamp((o.radius - distance) * falloff, 0.0, 1.0);
                // Only what rises off the surface's own plane, by 1 to 5%,
                // hides anything: a sample snapped to its pixel is a little
                // off the slice, which a grazing plane would take for a rise.
                let rise = clamp(dot(delta, normal) / distance * 25.0 - 0.25, 0.0, 1.0);
                let height = mix(low[side], dot(delta / distance, v), near * rise);
                horizon[side] = max(horizon[side], height);
            }
        }
        // The arc between the horizons, each point weighed by its cosine
        // to the normal.
        let h0 = -acos(clamp(horizon.y, -1.0, 1.0));
        let h1 = acos(clamp(horizon.x, -1.0, 1.0));
        let arc0 = cos_n + 2.0 * h0 * sin(n) - cos(2.0 * h0 - n);
        let arc1 = cos_n + 2.0 * h1 * sin(n) - cos(2.0 * h1 - n);
        visible += weight * 0.25 * (arc0 + arc1);
        // The same with nothing in the way. Over every direction it means
        // 1; over these few, dividing by it keeps an open surface at 1.
        open += weight * (cos_n + n * sin(n));
    }
    visible = clamp(visible / open, 0.0, 1.0);
    let small = clamp((reach - 1.5) / 3.0, 0.0, 1.0);
    return vec4<f32>(mix(1.0, visible, small), 0.0, 0.0, 1.0);
}

// The mean over the noise's 4x4 tile, one axis at a time: five pixels, the
// outer two at half weight, count each of the tile's four columns (or
// rows) once. A pixel off the plane of the one in the middle counts less,
// or not at all, so nothing crosses a silhouette or a fold.
fn blur(at: vec2<i32>, axis: vec2<i32>) -> f32 {
    let last = vec2<i32>(textureDimensions(other)) - 1;
    let z = textureLoad(other, at, 0).r;
    if (is_sky(z)) {
        return 1.0;
    }
    let after = textureLoad(other, min(at + axis, last), 0).r - z;
    let before = z - textureLoad(other, max(at - axis, vec2<i32>(0)), 0).r;
    let slope = select(before, after, abs(after) <= abs(before));
    let tolerance = 0.05 * o.radius + 2.0 * z / o.focal;
    var sum = textureLoad(source, at, 0).r;
    var total = 1.0;
    for (var i = -2; i <= 2; i++) {
        let there = at + axis * i;
        if (i == 0 || any(there < vec2<i32>(0)) || any(there > last)) {
            continue;
        }
        let off = abs(textureLoad(other, there, 0).r - (z + slope * f32(i)));
        let w = select(1.0, 0.5, abs(i) == 2) * clamp(1.5 - off / tolerance, 0.0, 1.0);
        sum += w * textureLoad(source, there, 0).r;
        total += w;
    }
    return sum / total;
}

@fragment
fn fs_blur_across(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    return vec4<f32>(blur(vec2<i32>(position.xy), vec2<i32>(1, 0)), 0.0, 0.0, 1.0);
}

@fragment
fn fs_blur_down(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    return vec4<f32>(blur(vec2<i32>(position.xy), vec2<i32>(0, 1)), 0.0, 0.0, 1.0);
}

// The environment's light that doesn't arrive, which blending subtracts
// from the frame.
@fragment
fn fs_apply(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let at = vec2<i32>(position.xy);
    let hidden = 1.0 - pow(textureLoad(source, at, 0).r, o.strength);
    return vec4<f32>(hidden * textureLoad(other, at, 0).rgb, 0.0);
}
