// The draw-arguments kernel (ADR-0085); cull_common.wgsl is put in front.

// Each group's indirect draw (`wgpu::util::DrawIndexedIndirectArgs`) and
// the view's draw and instance counts.
@group(0) @binding(0) var<storage, read> views: array<View>;
@group(0) @binding(1) var<storage, read> sums: array<u32>;
@group(0) @binding(2) var<storage, read> group_table: array<Group>;
@group(0) @binding(3) var<storage, read_write> args: array<u32>;
@group(0) @binding(4) var<storage, read_write> stats: array<atomic<u32>>;

@compute @workgroup_size(256)
fn draw_args(@builtin(global_invocation_id) id: vec3<u32>) {
    let view = views[id.z];
    let g = id.x;
    if (g >= view.group_count) {
        return;
    }
    let group = group_table[view.group_base + g];
    let first = view.slot_base + group.start;
    let n = sums[first + group.len] - sums[first];
    // A shadow view the GPU doesn't draw this frame draws nothing.
    let drawn = view.kind == 0u || atomicLoad(&stats[view.stats_base + STAT_REDRAW]) != 0u;
    let at = (view.args_base + g) * 5u;
    args[at] = group.index_count;
    args[at + 1u] = select(0u, n, drawn);
    args[at + 2u] = 0u;
    args[at + 3u] = 0u;
    args[at + 4u] = first;
    if (n > 0u) {
        atomicAdd(&stats[view.stats_base + STAT_INSTANCES], n);
        atomicAdd(&stats[view.stats_base + STAT_DRAWS], 1u);
    }
}

// Whether each shadow view is drawn this frame, and its clearing draw (a
// fullscreen triangle at the far plane, for a layer loaded rather than
// cleared): a view the CPU draws is; one it leaves to the GPU is when
// the digest of its casters differs from its layer's, which then takes
// the new one; a kept one isn't.
@group(0) @binding(5) var<storage, read_write> digests: array<u32>;
@group(0) @binding(6) var<storage, read_write> clear_args: array<u32>;

@compute @workgroup_size(64)
fn decide(@builtin(global_invocation_id) id: vec3<u32>) {
    let v = id.x;
    if (v >= views[0].view_count) {
        return;
    }
    let view = views[v];
    clear_args[v * 4u] = 3u;
    clear_args[v * 4u + 1u] = 0u;
    clear_args[v * 4u + 2u] = 0u;
    clear_args[v * 4u + 3u] = 0u;
    if (view.kind == 0u) {
        return;
    }
    let s = view.stats_base + STAT_DIGEST;
    let digest = vec3<u32>(atomicLoad(&stats[s]), atomicLoad(&stats[s + 1u]), atomicLoad(&stats[s + 2u]));
    let d = view.layer * 4u;
    let held = vec3<u32>(digests[d], digests[d + 1u], digests[d + 2u]);
    var redraw = view.mode == MODE_DRAW;
    if (view.mode == MODE_MAYBE) {
        redraw = any(digest != held);
        clear_args[v * 4u + 1u] = select(0u, 1u, redraw);
    }
    if (redraw) {
        digests[d] = digest.x;
        digests[d + 1u] = digest.y;
        digests[d + 2u] = digest.z;
        atomicStore(&stats[view.stats_base + STAT_REDRAW], 1u);
    }
}
