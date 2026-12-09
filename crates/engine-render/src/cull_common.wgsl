// GPU-driven culling (ADR-0085): every view's culling, level-of-detail
// choice and compaction into per-class instance lists, with each class's
// indirect draw, in compute.
//
// A frame's candidates are its instances: every drawable's own model and
// every scatter placement (ADR-0078), in (drawable, model) order. A view
// kind (the main view, or a shadow view) has a *slot* for each draw a
// candidate could make in it: the main view a slot for its whole draw and
// one for its crossfading draw (ADR-0068), a shadow view one for its cast.
// The slots are laid out on the CPU sorted by class and then by candidate,
// so each class's slots are one run, its *group*, and a view's compacted
// list has each class's instances in candidate order: the order the CPU's
// batches had them in (ADR-0055).
//
// Per frame: `cull` writes every slot's flag (drawn or not) and entry (a
// visible-list entry, `encode_visible`) for every view; `scan_*` turn the
// flags into an exclusive prefix sum; `compact` moves each drawn entry to
// its place in its group's run of the visible list; `args` writes each
// group's indirect draw and the view's draw and instance counts. Nothing
// depends on the order threads run in: every output's place comes from
// the prefix sum, and the counters are sums.

// One candidate (`CullInstance` in gpu/cull.rs).
struct Instance {
    // The bounds' sphere in the world, `w` its radius; `w < 0` for none:
    // never culled (ADR-0065).
    sphere: vec4<f32>,
    // The bounds' world-axis-aligned box: centre and half extents.
    box_center: vec4<f32>,
    box_extents: vec4<f32>,
    // The level of detail's sphere in the world (`WorldLod`); `w < 0`
    // for none: drawn whole wherever it's seen.
    lod: vec4<f32>,
    // x, y: the band's `lo` and `hi` (`hi` meaningful only when z is 1).
    band: vec4<f32>,
    // The visible-list entry's model index.
    model: u32,
    // What the stats count it as one of (`FrameTables::span`), and its
    // level.
    span: u32,
    level: u32,
    // Its slots: the main view's whole and crossfading draws, a shadow
    // view's cast; `NONE` for a draw it never makes.
    slot_main: u32,
    slot_fade: u32,
    slot_shadow: u32,
    _pad0: u32,
    _pad1: u32,
};

// One view (`CullView` in gpu/cull.rs).
struct View {
    planes: array<vec4<f32>, 6>,
    // A sun cascade's receivers (ADR-0076): planes its casters' swept
    // spheres must reach. `sweep.w` is 1 when there are any.
    region: array<vec4<f32>, 6>,
    sweep: vec4<f32>,
    // A spot's cone: apex and outer half-angle, axis and 1 when there is
    // one.
    cone_apex: vec4<f32>,
    cone_axis: vec4<f32>,
    // Where levels are chosen from (`LodEye`): the point, and the
    // projection's vertical scale.
    eye: vec4<f32>,
    // x: the screen-size cap (`LodEye::limit`) over the radius; y: 1 when
    // levels crossfade.
    lod: vec4<f32>,
    // 0: the main view; 1: a shadow view.
    kind: u32,
    // Where its slots start among every view's.
    slot_base: u32,
    // Where its kind's slot layout starts in `slot_starts`, and its slot
    // count.
    layout_base: u32,
    slots: u32,
    // Where its counters start in `stats`, and its span bits in `spans`.
    stats_base: u32,
    span_base: u32,
    // Where its groups start in `groups` and its draws in `args`, and how
    // many groups it has.
    group_base: u32,
    args_base: u32,
    group_count: u32,
    // A shadow view's mode (`MODE_*`), and its layer's place among the
    // digests.
    mode: u32,
    layer: u32,
    // The frame's candidates and views.
    candidates: u32,
    view_count: u32,
    _pad0: u32,
    _pad1: u32,
    _pad2: u32,
};

// One class's run of a view kind's slots.
struct Group {
    start: u32,
    len: u32,
    index_count: u32,
    _pad: u32,
};

// What a scan dispatch works on, in `scan`'s words.
struct ScanLevel {
    offset: u32,
    len: u32,
    sums: u32,
    _pad: u32,
};

const NONE: u32 = 0xffffffffu;
const LOD_FADE: f32 = 1.1;
const FADE_INVERT: u32 = 0x80u;
// A view's counters, in `stats`: the entities it drew, its instances,
// its draws, the instances that crossfade, then the instances at each
// level.
const STAT_ENTITIES: u32 = 0u;
const STAT_INSTANCES: u32 = 1u;
const STAT_DRAWS: u32 = 2u;
const STAT_FADED: u32 = 3u;
const STAT_LEVELS: u32 = 4u;
const MAX_LEVEL: u32 = 4u;
// A digest of what a shadow view culled, its sum and xor of each entry's
// hash and its count, and whether it's drawn this frame.
const STAT_DIGEST: u32 = 9u;
const STAT_REDRAW: u32 = 12u;
// A shadow view's modes: drawn, drawn when its casters differ from what
// its layer holds, or kept.
const MODE_DRAW: u32 = 1u;
const MODE_MAYBE: u32 = 2u;
const SCAN_BLOCK: u32 = 1024u;

