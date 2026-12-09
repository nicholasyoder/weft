// The compaction kernel (ADR-0085); cull_common.wgsl is put in front.

// Compaction: each drawn slot's entry to its place in its group's run.
// `sums` is the scanned flags (with one more word, the total, at the end).
@group(0) @binding(0) var<storage, read> views: array<View>;
@group(0) @binding(1) var<storage, read> sums: array<u32>;
@group(0) @binding(2) var<storage, read> entries: array<u32>;
@group(0) @binding(3) var<storage, read> slot_starts: array<u32>;
@group(0) @binding(4) var<storage, read_write> visible: array<u32>;

@compute @workgroup_size(256)
fn compact(
    @builtin(global_invocation_id) id: vec3<u32>,
    @builtin(num_workgroups) groups: vec3<u32>,
) {
    let view = views[id.z];
    let j = id.x + id.y * groups.x * 256u;
    if (j >= view.slots) {
        return;
    }
    let slot = view.slot_base + j;
    if (sums[slot + 1u] == sums[slot]) {
        return;
    }
    let start = view.slot_base + slot_starts[view.layout_base + j];
    visible[start + sums[slot] - sums[start]] = entries[slot];
}

