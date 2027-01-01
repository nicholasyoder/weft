// ---------------------------------------------------------------------------
// liquid_sort.wgsl — puts a box's particles (liquid_sim.wgsl) in the order
// of the cells they're in, and leaves out the dead: a counting sort.
// Neighbours in space are then neighbours in memory, which is what makes
// scattering them fast.
// ---------------------------------------------------------------------------

struct Sorted {
    n: vec4<i32>,
};

struct Particle {
    x: vec4<f32>,
    d: vec4<f32>,
    c0: vec4<f32>,
    c1: vec4<f32>,
    c2: vec4<f32>,
};

@group(0) @binding(0) var<uniform> p: Sorted;
@group(0) @binding(1) var<storage, read> from_parts: array<Particle>;
@group(0) @binding(2) var<storage, read_write> to_parts: array<Particle>;
// How many are in each cell, and then how many before each; after them
// the same of each block of 256.
@group(0) @binding(3) var<storage, read_write> cells: array<atomic<u32>>;
@group(0) @binding(4) var<storage, read_write> ctl: array<atomic<u32>>;

fn cells_n() -> u32 {
    return u32(p.n.x * p.n.y * p.n.z);
}

fn cell_of(x: vec3<f32>) -> u32 {
    let c = clamp(vec3<i32>(floor(x)), vec3<i32>(0), p.n.xyz - 1);
    return u32((c.z * p.n.y + c.y) * p.n.x + c.x);
}

fn live() -> u32 {
    return min(atomicLoad(&ctl[0]), u32(p.n.w));
}

@compute @workgroup_size(256)
fn clear(@builtin(global_invocation_id) id: vec3<u32>, @builtin(num_workgroups) nw: vec3<u32>) {
    let i = id.y * nw.x * 256u + id.x;
    if (i < arrayLength(&cells)) {
        atomicStore(&cells[i], 0u);
    }
}

@compute @workgroup_size(64)
fn count(@builtin(global_invocation_id) id: vec3<u32>, @builtin(num_workgroups) nw: vec3<u32>) {
    let i = id.y * nw.x * 64u + id.x;
    if (i >= live()) {
        return;
    }
    let x = from_parts[i].x;
    if (x.w > 0.0) {
        atomicAdd(&cells[cell_of(x.xyz)], 1u);
    }
}

var<workgroup> sums: array<u32, 256>;

@compute @workgroup_size(256)
fn blocks(@builtin(local_invocation_index) i: u32, @builtin(workgroup_id) block: vec3<u32>) {
    let base = block.x * 256u;
    sums[i] = select(0u, atomicLoad(&cells[base + i]), base + i < cells_n());
    for (var step = 1u; step < 256u; step *= 2u) {
        workgroupBarrier();
        let before = (i & ~(step - 1u)) - 1u;
        if ((i & step) != 0u) {
            sums[i] += sums[before];
        }
    }
    workgroupBarrier();
    if (base + i < cells_n()) {
        // How many are before it, in its block.
        atomicStore(&cells[base + i], select(sums[max(i, 1u) - 1u], 0u, i == 0u));
    }
    if (i == 255u) {
        atomicStore(&cells[cells_n() + block.x], sums[255]);
    }
}

@compute @workgroup_size(1)
fn total() {
    let n = (cells_n() + 255u) / 256u;
    var sum = 0u;
    for (var i = 0u; i < n; i++) {
        let here = atomicLoad(&cells[cells_n() + i]);
        atomicStore(&cells[cells_n() + i], sum);
        sum += here;
    }
    atomicStore(&ctl[4], live());
    atomicStore(&ctl[0], sum);
}

@compute @workgroup_size(64)
fn place(@builtin(global_invocation_id) id: vec3<u32>, @builtin(num_workgroups) nw: vec3<u32>) {
    let i = id.y * nw.x * 64u + id.x;
    if (i >= atomicLoad(&ctl[4])) {
        return;
    }
    let q = from_parts[i];
    if (q.x.w > 0.0) {
        let c = cell_of(q.x.xyz);
        let at = atomicLoad(&cells[cells_n() + c / 256u]) + atomicAdd(&cells[c], 1u);
        to_parts[at] = q;
    }
}
