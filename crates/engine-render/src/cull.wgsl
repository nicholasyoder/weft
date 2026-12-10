// The cull kernel (ADR-0085); cull_common.wgsl is put in front.

@group(0) @binding(0) var<storage, read> instances: array<Instance>;
@group(0) @binding(1) var<storage, read> views: array<View>;
@group(0) @binding(2) var<storage, read_write> flags: array<u32>;
@group(0) @binding(3) var<storage, read_write> entries: array<u32>;
@group(0) @binding(4) var<storage, read_write> stats: array<atomic<u32>>;
@group(0) @binding(5) var<storage, read_write> spans: array<atomic<u32>>;

// `WorldBounds::in_frustum`: neither the sphere nor the box wholly
// outside one plane.
fn in_frustum(planes: array<vec4<f32>, 6>, inst: Instance) -> bool {
    for (var p = 0u; p < 6u; p++) {
        let plane = planes[p];
        let n = plane.xyz;
        if (dot(n, inst.sphere.xyz) + plane.w < -inst.sphere.w) {
            return false;
        }
        if (dot(n, inst.box_center.xyz) + plane.w < -dot(abs(n), inst.box_extents.xyz)) {
            return false;
        }
    }
    return true;
}

// `CascadeReceivers::reached_by`: some point of the segment the sphere's
// centre sweeps down the light within `radius` of every plane at once,
// the segment clipped by each plane in turn.
fn reaches_region(view: View, center: vec3<f32>, radius: f32) -> bool {
    let end = center + view.sweep.xyz;
    var t0 = 0.0;
    var t1 = 1.0;
    for (var p = 0u; p < 6u; p++) {
        let plane = view.region[p];
        let n = plane.xyz;
        let a = dot(n, center) + plane.w + radius;
        let b = dot(n, end) + plane.w + radius;
        if (a < 0.0 && b < 0.0) {
            return false;
        }
        if (a < 0.0) {
            t0 = max(t0, a / (a - b));
        } else if (b < 0.0) {
            t1 = min(t1, a / (a - b));
        }
        if (t0 > t1) {
            return false;
        }
    }
    return true;
}

// `SpotCone::reaches`.
fn reaches_cone(view: View, center: vec3<f32>, radius: f32) -> bool {
    let to = center - view.cone_apex.xyz;
    let distance = length(to);
    if (distance <= radius) {
        return true;
    }
    let angle = acos(clamp(dot(to, view.cone_axis.xyz) / distance, -1.0, 1.0));
    return angle - asin(radius / distance) <= view.cone_apex.w;
}

// The finer level's weight across a switch at `t`, in 127ths
// (`WorldLod::select`), rounded half away from zero as Rust's `round`.
fn fade_weight(s: f32, t: f32) -> u32 {
    let w = (log(s / t) / log(LOD_FADE) + 1.0) * 0.5;
    return u32(floor(clamp(w, 0.0, 1.0) * 127.0 + 0.5));
}

// `WorldLod::select`: the fade code `view` draws this candidate's level
// with, or NONE.
fn lod_select(view: View, inst: Instance) -> u32 {
    if (inst.lod.w < 0.0) {
        return 0u;
    }
    let radius = inst.lod.w;
    let s = min(
        radius * view.eye.w / max(distance(view.eye.xyz, inst.lod.xyz), 1e-6),
        radius * view.lod.x,
    );
    let lo = inst.band.x;
    let hi = inst.band.y;
    let hi_finite = inst.band.z != 0.0;
    if (view.lod.y == 0.0) {
        if (s >= lo && (!hi_finite || s < hi)) {
            return 0u;
        }
        return NONE;
    }
    if ((hi_finite && s >= hi * LOD_FADE) || s < lo / LOD_FADE) {
        return NONE;
    }
    if (hi_finite && s >= hi / LOD_FADE) {
        let q = fade_weight(s, hi);
        return select(NONE, FADE_INVERT | q, q < 127u);
    }
    if (lo > 0.0 && s < lo * LOD_FADE) {
        let q = fade_weight(s, lo);
        return select(NONE, q, q > 0u);
    }
    return 0u;
}

// A well-mixed hash of a visible-list entry (a PCG step), for a shadow
// view's digest.
fn entry_hash(entry: u32) -> u32 {
    let state = entry * 747796405u + 2891336453u;
    let word = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
    return (word >> 22u) ^ word;
}

fn count(view: View, inst: Instance, fade: u32, entry: u32) {
    if (view.kind != 0u) {
        let h = entry_hash(entry);
        atomicAdd(&stats[view.stats_base + STAT_DIGEST], h);
        atomicXor(&stats[view.stats_base + STAT_DIGEST + 1u], h);
        atomicAdd(&stats[view.stats_base + STAT_DIGEST + 2u], 1u);
    }
    let word = view.span_base + inst.span / 32u;
    let bit = 1u << (inst.span % 32u);
    if ((atomicOr(&spans[word], bit) & bit) == 0u) {
        atomicAdd(&stats[view.stats_base + STAT_ENTITIES], 1u);
    }
    atomicAdd(&stats[view.stats_base + STAT_LEVELS + min(inst.level, MAX_LEVEL)], 1u);
    if (fade != 0u) {
        atomicAdd(&stats[view.stats_base + STAT_FADED], 1u);
    }
}

// One thread per candidate and view (`y`, with `x` spread over two
// dimensions past 65,535 workgroups).
@compute @workgroup_size(256)
fn cull(
    @builtin(global_invocation_id) id: vec3<u32>,
    @builtin(num_workgroups) groups: vec3<u32>,
) {
    let i = id.x + id.y * groups.x * 256u;
    let view = views[id.z];
    if (i >= view.candidates) {
        return;
    }
    let inst = instances[i];
    var a = NONE;
    var b = NONE;
    if (view.kind == 0u) {
        a = inst.slot_main;
        b = inst.slot_fade;
    } else {
        a = inst.slot_shadow;
    }
    if (a == NONE) {
        return;
    }
    var fade = lod_select(view, inst);
    if (fade != NONE && inst.sphere.w >= 0.0) {
        var seen = in_frustum(view.planes, inst);
        if (seen && view.cone_axis.w != 0.0) {
            seen = reaches_cone(view, inst.sphere.xyz, inst.sphere.w);
        }
        if (seen && view.sweep.w != 0.0) {
            seen = reaches_region(view, inst.sphere.xyz, inst.sphere.w);
        }
        if (!seen) {
            fade = NONE;
        }
    }
    let entry = inst.model | (select(0u, fade, fade != NONE) << 24u);
    // The whole draw's slot, and a crossfading draw's.
    let whole = fade == 0u;
    let faded = fade != NONE && fade != 0u;
    flags[view.slot_base + a] = select(0u, 1u, whole || (faded && b == NONE));
    entries[view.slot_base + a] = entry;
    if (b != NONE) {
        flags[view.slot_base + b] = select(0u, 1u, faded);
        entries[view.slot_base + b] = entry;
    }
    if (fade != NONE) {
        count(view, inst, fade, entry);
    }
}

