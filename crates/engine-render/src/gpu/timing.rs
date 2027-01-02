//! GPU timestamp queries around each pass of a frame, and inside the main
//! pass between what it draws (ADR-0075). On unless turned off
//! (`set_enabled`). Optional: an adapter without
//! `TIMESTAMP_QUERY` times nothing and every frame's GPU times are `None`;
//! without `TIMESTAMP_QUERY_INSIDE_PASSES` the main pass isn't split.

use crate::gpu::GpuQueue;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::sync::mpsc;
use std::time::Instant;

use crate::error::RenderError;
use crate::timing::{CpuTimes, FrameTiming, GpuTimes, MainSections};

/// Timestamps one frame can write: two per pass, one per section of the
/// main pass. Plenty for every shadow view, the bloom chain and the UI.
const QUERIES: u32 = 1024;
/// Kept for the passes after the main one: its sections stop short of
/// these, so a main pass of many alternating sections can't starve them.
const RESERVED_FOR_PASSES: u32 = 128;
/// Frames a window can have in flight with their timestamps unread; a
/// frame with none free goes untimed on the GPU.
const READBACKS: usize = 4;

/// What part of the main pass a run of draws is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Section {
    Meshes,
    Terrain,
    Impostors,
    Sky,
    Particles,
}

/// A timed pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Mark {
    /// The GPU's culling (ADR-0085), a compute pass.
    Cull,
    /// The `n`th of the frame's shadow targets.
    Shadow(usize),
    /// Lights and decals into clusters (ADR-0109), a compute pass.
    Clusters,
    Main,
    /// Ambient occlusion's passes (ADR-0105).
    AmbientOcclusion,
    /// What's drawn over the opaque scene, and its depth in metres
    /// (ADR-0107).
    SeeThrough,
    /// View models (ADR-0122).
    ViewModels,
    /// Picture-in-Picture magnified optic pass.
    Optic,
    /// Live water's steps, a compute pass.
    WaterSim,
    /// Liquids' steps, and putting their particles in order.
    Liquid,
    LiquidSort,
    /// Drawing them, but for the last of it, which is `SeeThrough`'s.
    LiquidSurface,
    /// Fires' steps, their light, and drawing them, the last inside a
    /// see-through pass (ADR-0130).
    CombustionSim,
    CombustionLight,
    CombustionDraw,
    /// Live water's surface, inside a see-through pass.
    WaterSurface,
    Bloom,
    Tonemap,
    Ui,
}

/// Where one frame's timestamps went in the query set.
#[derive(Debug, Clone, Default)]
struct Layout {
    /// Each pass's start; its end is the next query.
    passes: Vec<(Mark, u32)>,
    /// Each section of the main pass, at its first draw.
    sections: Vec<(Section, u32)>,
    /// A section was left untimed for want of queries.
    overflow: bool,
    shadow_views: usize,
    count: u32,
}

impl Layout {
    /// The bytes its timestamps take.
    fn bytes(&self) -> u64 {
        u64::from(self.count) * wgpu::QUERY_SIZE as u64
    }
}

/// One frame's timestamps, resolved and copied into a readback buffer.
pub(crate) struct Pending {
    buffer: wgpu::Buffer,
    layout: Layout,
}

/// A window's frame with its CPU times: its timestamps being mapped, or
/// none when it wasn't timed.
struct InFlight {
    timed: Option<(Pending, mpsc::Receiver<Result<(), wgpu::BufferAsyncError>>)>,
    cpu: CpuTimes,
}

struct Queries {
    set: wgpu::QuerySet,
    resolve: wgpu::Buffer,
    free: Vec<wgpu::Buffer>,
    inside_passes: bool,
    /// Nanoseconds a tick.
    period: f64,
}

/// The frame timer: a query set, its readback buffers, and the frame being
/// recorded. Interior mutability, so passes recorded while other parts of
/// the context are borrowed can take timestamps through `&self`.
pub(super) struct GpuTimer {
    queries: Option<Queries>,
    /// Whether frames are timed at all (`set_enabled`).
    enabled: bool,
    /// Whether this frame is being timed (a readback buffer was free).
    active: Cell<bool>,
    next: Cell<u32>,
    layout: RefCell<Layout>,
    in_flight: VecDeque<InFlight>,
}

impl GpuTimer {
    pub(super) fn new(device: &wgpu::Device, queue: &GpuQueue) -> Self {
        let features = device.features();
        let queries = features.contains(wgpu::Features::TIMESTAMP_QUERY).then(|| {
            let size = u64::from(QUERIES) * wgpu::QUERY_SIZE as u64;
            let buffer = |label, usage| {
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(label),
                    size,
                    usage,
                    mapped_at_creation: false,
                })
            };
            Queries {
                set: device.create_query_set(&wgpu::QuerySetDescriptor {
                    label: Some("weft-frame-timestamps"),
                    ty: wgpu::QueryType::Timestamp,
                    count: QUERIES,
                }),
                resolve: buffer(
                    "weft-timestamp-resolve",
                    wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
                ),
                free: (0..READBACKS)
                    .map(|_| {
                        buffer(
                            "weft-timestamp-readback",
                            wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                        )
                    })
                    .collect(),
                inside_passes: features.contains(wgpu::Features::TIMESTAMP_QUERY_INSIDE_PASSES),
                period: f64::from(queue.get_timestamp_period()),
            }
        });
        Self {
            queries,
            enabled: true,
            active: Cell::new(false),
            next: Cell::new(0),
            layout: RefCell::new(Layout::default()),
            in_flight: VecDeque::new(),
        }
    }

    /// A timer that times nothing, as on an adapter without timestamp
    /// queries.
    #[cfg(test)]
    pub(super) fn without_queries() -> Self {
        Self {
            queries: None,
            enabled: false,
            active: Cell::new(false),
            next: Cell::new(0),
            layout: RefCell::new(Layout::default()),
            in_flight: VecDeque::new(),
        }
    }

    /// Times frames on the GPU from now on, or stops, when the adapter can.
    pub(super) fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    /// What GPU times come from (`RenderTiming::gpu_timestamps`): `None`
    /// when not enabled or not supported.
    pub(super) fn source(&self) -> Option<&'static str> {
        self.queries
            .as_ref()
            .filter(|_| self.enabled)
            .map(|q| match q.inside_passes {
                true => "sections",
                false => "passes",
            })
    }

    /// Starts timing a frame, if the adapter can and a readback buffer is
    /// free.
    pub(super) fn begin_frame(&self) {
        self.active
            .set(self.enabled && self.queries.as_ref().is_some_and(|q| !q.free.is_empty()));
        self.next.set(0);
        *self.layout.borrow_mut() = Layout::default();
    }

    /// `n` more queries, if this frame is timed and `n` fit (with `keep`
    /// still free after them): the first one's index.
    fn take(&self, n: u32, keep: u32) -> Option<u32> {
        let at = self.next.get();
        (self.active.get() && at + n + keep <= QUERIES).then(|| {
            self.next.set(at + n);
            at
        })
    }

    /// The timestamp writes for a pass about to begin, recorded as `mark`.
    pub(super) fn pass(&self, mark: Mark) -> Option<wgpu::RenderPassTimestampWrites<'_>> {
        let queries = self.queries.as_ref()?;
        let at = self.take(2, 0)?;
        self.layout.borrow_mut().passes.push((mark, at));
        Some(wgpu::RenderPassTimestampWrites {
            query_set: &queries.set,
            beginning_of_pass_write_index: Some(at),
            end_of_pass_write_index: Some(at + 1),
        })
    }

    /// The timestamp writes for a compute pass about to begin, recorded
    /// as `mark`.
    pub(super) fn compute_pass(&self, mark: Mark) -> Option<wgpu::ComputePassTimestampWrites<'_>> {
        let queries = self.queries.as_ref()?;
        let at = self.take(2, 0)?;
        self.layout.borrow_mut().passes.push((mark, at));
        Some(wgpu::ComputePassTimestampWrites {
            query_set: &queries.set,
            beginning_of_pass_write_index: Some(at),
            end_of_pass_write_index: Some(at + 1),
        })
    }

    /// Times what `draw` records inside a pass as `mark`, when the adapter
    /// can.
    pub(super) fn span(
        &self,
        pass: &mut wgpu::RenderPass,
        mark: Mark,
        draw: impl FnOnce(&mut wgpu::RenderPass),
    ) {
        let queries = self.queries.as_ref().filter(|q| q.inside_passes);
        let Some((queries, at)) = queries.and_then(|q| Some((q, self.take(2, 0)?))) else {
            return draw(pass);
        };
        pass.write_timestamp(&queries.set, at);
        draw(pass);
        pass.write_timestamp(&queries.set, at + 1);
        self.layout.borrow_mut().passes.push((mark, at));
    }

    /// Marks where `section` of the main pass begins, when the adapter can
    /// write timestamps inside a pass.
    pub(super) fn section(&self, pass: &mut wgpu::RenderPass, section: Section) {
        let Some(queries) = self.queries.as_ref().filter(|q| q.inside_passes) else {
            return;
        };
        if !self.active.get() {
            return;
        }
        let mut layout = self.layout.borrow_mut();
        match self.take(1, RESERVED_FOR_PASSES) {
            Some(at) if !layout.overflow => {
                pass.write_timestamp(&queries.set, at);
                layout.sections.push((section, at));
            }
            _ => layout.overflow = true,
        }
    }

    /// Resolves the frame's timestamps into a free readback buffer through
    /// `encoder`, if the frame was timed. `shadow_views` is how many shadow
    /// targets the frame had.
    pub(super) fn finish(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        shadow_views: usize,
    ) -> Option<Pending> {
        let count = self.next.get();
        let active = self.active.replace(false);
        let queries = self.queries.as_mut()?;
        if !active || count == 0 {
            return None;
        }
        let buffer = queries.free.pop()?;
        encoder.resolve_query_set(&queries.set, 0..count, &queries.resolve, 0);
        let mut layout = self.layout.take();
        layout.shadow_views = shadow_views;
        layout.count = count;
        encoder.copy_buffer_to_buffer(&queries.resolve, 0, &buffer, 0, layout.bytes());
        Some(Pending { buffer, layout })
    }

    /// Reads a submitted frame's timestamps, waiting for the GPU.
    pub(super) fn read(
        &mut self,
        device: &wgpu::Device,
        pending: Pending,
    ) -> Result<GpuTimes, RenderError> {
        let bytes = super::resources::map_readback(device, &pending.buffer);
        let times = bytes.map(|b| self.times(&pending.layout, &b));
        self.release(pending.buffer);
        times
    }

    /// Hands a window's submitted frame over to be read when the GPU is
    /// done with it (`collect`); a frame without `pending` is done now.
    pub(super) fn submitted(&mut self, pending: Option<Pending>, cpu: CpuTimes) {
        let timed = pending.map(|pending| {
            let (tx, mapped) = mpsc::channel();
            pending.buffer.slice(..pending.layout.bytes()).map_async(
                wgpu::MapMode::Read,
                move |r| {
                    let _ = tx.send(r);
                },
            );
            (pending, mapped)
        });
        self.in_flight.push_back(InFlight { timed, cpu });
    }

    /// The window's frames whose GPU work has finished, oldest first, with
    /// their GPU times (`None` for one that wasn't timed). Doesn't wait.
    pub(super) fn collect(&mut self, device: &wgpu::Device) -> Vec<FrameTiming> {
        if self.in_flight.is_empty() {
            return Vec::new();
        }
        let _ = device.poll(wgpu::PollType::Poll);
        let mut done = Vec::new();
        while let Some(front) = self.in_flight.front() {
            let result = match &front.timed {
                None => None,
                Some((_, mapped)) => match mapped.try_recv() {
                    Ok(result) => Some(result),
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => Some(Err(wgpu::BufferAsyncError)),
                },
            };
            let InFlight { timed, cpu } = self.in_flight.pop_front().unwrap();
            let gpu = timed.and_then(|(pending, _)| {
                let range = pending.buffer.slice(..pending.layout.bytes());
                let times = match result {
                    Some(Ok(())) => range
                        .get_mapped_range()
                        .ok()
                        .map(|bytes| self.times(&pending.layout, &bytes)),
                    _ => None,
                };
                if times.is_some() {
                    pending.buffer.unmap();
                }
                self.release(pending.buffer);
                times
            });
            done.push(FrameTiming { cpu, gpu });
        }
        done
    }

    fn release(&mut self, buffer: wgpu::Buffer) {
        if let Some(q) = &mut self.queries {
            q.free.push(buffer);
        }
    }

    /// One frame's GPU times from its resolved timestamps `bytes`.
    fn times(&self, layout: &Layout, bytes: &[u8]) -> GpuTimes {
        let queries = self.queries.as_ref().expect("only a timed frame is read");
        let stamps: Vec<u64> = bytes
            .as_chunks::<8>()
            .0
            .iter()
            .map(|b| u64::from_le_bytes(*b))
            .collect();
        frame_times(layout, &stamps, queries.period, queries.inside_passes)
    }
}

/// What `layout`'s passes took, from their timestamps `stamps`, `period`
/// nanoseconds a tick. A pair out of order (a wrapped or reset counter)
/// counts as 0.
fn frame_times(layout: &Layout, stamps: &[u64], period: f64, inside_passes: bool) -> GpuTimes {
    let ms = |from: u32, to: u32| {
        let (a, b) = (stamps[from as usize], stamps[to as usize]);
        b.saturating_sub(a) as f64 * period / 1e6
    };
    let mut times = GpuTimes {
        shadow_views: vec![None; layout.shadow_views],
        ..GpuTimes::default()
    };
    let (mut first, mut last) = (u64::MAX, 0);
    let mut main_end = None;
    for &(mark, at) in &layout.passes {
        first = first.min(stamps[at as usize]);
        last = last.max(stamps[at as usize + 1]);
        let t = ms(at, at + 1);
        match mark {
            Mark::Cull => *times.cull.get_or_insert(0.0) += t,
            Mark::Shadow(i) => {
                times.shadow += t;
                if let Some(view) = times.shadow_views.get_mut(i) {
                    *view = Some(t);
                }
            }
            Mark::Clusters => *times.clusters.get_or_insert(0.0) += t,
            Mark::Main => {
                times.main = t;
                main_end = Some(at + 1);
            }
            Mark::AmbientOcclusion => *times.ambient_occlusion.get_or_insert(0.0) += t,
            Mark::SeeThrough => *times.see_through.get_or_insert(0.0) += t,
            Mark::ViewModels => *times.view_models.get_or_insert(0.0) += t,
            Mark::Optic => *times.optic.get_or_insert(0.0) += t,
            Mark::WaterSim => *times.water_sim.get_or_insert(0.0) += t,
            Mark::Liquid => *times.liquid_sim.get_or_insert(0.0) += t,
            Mark::LiquidSort => *times.liquid_sort.get_or_insert(0.0) += t,
            Mark::LiquidSurface => *times.liquid_surface.get_or_insert(0.0) += t,
            Mark::CombustionSim => *times.combustion_sim.get_or_insert(0.0) += t,
            Mark::CombustionLight => *times.combustion_light.get_or_insert(0.0) += t,
            Mark::CombustionDraw => *times.combustion_draw.get_or_insert(0.0) += t,
            Mark::WaterSurface => *times.water_surface.get_or_insert(0.0) += t,
            Mark::Bloom => *times.bloom.get_or_insert(0.0) += t,
            Mark::Tonemap => times.tonemap = t,
            Mark::Ui => *times.ui.get_or_insert(0.0) += t,
        }
    }
    if first <= last {
        times.frame = (last - first) as f64 * period / 1e6;
    }
    if let (true, false, Some(end)) = (inside_passes, layout.overflow, main_end) {
        let mut sections = MainSections::default();
        for (i, &(section, at)) in layout.sections.iter().enumerate() {
            let to = layout.sections.get(i + 1).map_or(end, |&(_, next)| next);
            let t = ms(at, to);
            *match section {
                Section::Meshes => &mut sections.meshes,
                Section::Terrain => &mut sections.terrain,
                Section::Impostors => &mut sections.impostors,
                Section::Sky => &mut sections.sky,
                Section::Particles => &mut sections.particles,
            } += t;
        }
        times.main_sections = Some(sections);
    }
    times
}

/// Milliseconds since `since`, and restarts it: one step of a frame's CPU
/// times.
pub(crate) fn lap(since: &mut Instant) -> f64 {
    let now = Instant::now();
    let ms = now.duration_since(*since).as_secs_f64() * 1e3;
    *since = now;
    ms
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passes_and_sections_take_the_time_between_their_timestamps() {
        // A shadow view, the main pass split in three, the tone map; a
        // nanosecond a tick.
        let layout = Layout {
            passes: vec![(Mark::Shadow(1), 0), (Mark::Main, 2), (Mark::Tonemap, 7)],
            sections: vec![
                (Section::Meshes, 4),
                (Section::Terrain, 5),
                (Section::Sky, 6),
            ],
            overflow: false,
            shadow_views: 2,
            count: 9,
        };
        let ms = 1_000_000;
        let stamps = [0, 2, 3, 9, 3, 5, 8, 10, 11].map(|t: u64| t * ms);
        let times = frame_times(&layout, &stamps, 1.0, true);
        assert_eq!(times.shadow_views, vec![None, Some(2.0)]);
        assert_eq!(times.shadow, 2.0);
        assert_eq!(times.main, 6.0);
        assert_eq!(times.tonemap, 1.0);
        assert_eq!(times.bloom, None);
        assert_eq!(times.ui, None);
        assert_eq!(times.frame, 11.0);
        let sections = times.main_sections.unwrap();
        assert_eq!(
            (sections.meshes, sections.terrain, sections.sky),
            (2.0, 3.0, 1.0)
        );
        // Without timestamps inside passes, or past the query set, the
        // main pass isn't split.
        assert_eq!(
            frame_times(&layout, &stamps, 1.0, false).main_sections,
            None
        );
        let overflow = Layout {
            overflow: true,
            ..layout
        };
        assert_eq!(
            frame_times(&overflow, &stamps, 1.0, true).main_sections,
            None
        );
    }

    #[test]
    fn a_pair_out_of_order_counts_as_nothing() {
        let layout = Layout {
            passes: vec![(Mark::Main, 0)],
            count: 2,
            ..Layout::default()
        };
        let times = frame_times(&layout, &[10, 4], 1.0, false);
        assert_eq!(times.main, 0.0);
        assert_eq!(times.frame, 0.0);
    }
}
