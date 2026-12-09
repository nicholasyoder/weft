// The scan kernels (ADR-0085); cull_common.wgsl is put in front.

// The scan: an exclusive prefix sum over `flags` in place, a block of
// 1,024 at a time, each block's total into the next level's words, which
// are scanned the same way, then added back (`scan_add`).
@group(0) @binding(0) var<storage, read_write> scan: array<u32>;
@group(0) @binding(1) var<uniform> level: ScanLevel;

var<workgroup> partial: array<u32, 256>;

@compute @workgroup_size(256)
fn scan_block(
    @builtin(workgroup_id) wid: vec3<u32>,
    @builtin(local_invocation_index) t: u32,
    @builtin(num_workgroups) groups: vec3<u32>,
) {
    let block = wid.x + wid.y * groups.x;
    let base = block * SCAN_BLOCK + t * 4u;
    var v = vec4<u32>(0u);
    for (var k = 0u; k < 4u; k++) {
        if (base + k < level.len) {
            v[k] = scan[level.offset + base + k];
        }
    }
    let total = v.x + v.y + v.z + v.w;
    partial[t] = total;
    workgroupBarrier();
    // Hillis and Steele over the 256 threads' totals: inclusive.
    for (var d = 1u; d < 256u; d <<= 1u) {
        var add = 0u;
        if (t >= d) {
            add = partial[t - d];
        }
        workgroupBarrier();
        partial[t] += add;
        workgroupBarrier();
    }
    var run = partial[t] - total;
    for (var k = 0u; k < 4u; k++) {
        if (base + k < level.len) {
            scan[level.offset + base + k] = run;
        }
        run += v[k];
    }
    if (t == 255u) {
        scan[level.sums + block] = partial[255];
    }
}

@compute @workgroup_size(256)
fn scan_add(
    @builtin(workgroup_id) wid: vec3<u32>,
    @builtin(local_invocation_index) t: u32,
    @builtin(num_workgroups) groups: vec3<u32>,
) {
    let block = wid.x + wid.y * groups.x;
    let add = scan[level.sums + block];
    let base = block * SCAN_BLOCK + t * 4u;
    for (var k = 0u; k < 4u; k++) {
        if (base + k < level.len) {
            scan[level.offset + base + k] += add;
        }
    }
}

