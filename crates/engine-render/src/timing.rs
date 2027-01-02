//! Frame time (ADR-0075): how long a frame took, on the CPU per step and
//! on the GPU per pass. Measured, so never deterministic: it's reported
//! beside what a frame drew (`RenderStats`), never in a world dump.

use serde::Serialize;

/// CPU milliseconds one frame spent in each step, on the thread that
/// rendered it. `total` is the whole call: in a window from acquiring the
/// surface frame to presenting it, offscreen from extraction to the
/// pixels' readback.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct CpuTimes {
    /// Reading the world: the camera, lights and environment, and syncing
    /// every `MeshRef`'s and `Terrain`'s components into the kept
    /// drawables (ADR-0058).
    pub extract: f64,
    /// Capturing the light probes (ADR-0054), their GPU work and CPU
    /// prefiltering included; 0 on a frame that didn't recapture them.
    pub probes: f64,
    /// Pipelines, frame targets, the sky, the GPU state of new or changed
    /// drawables (asset uploads included) and the frame's tables.
    pub prepare: f64,
    /// Choosing levels of detail, culling and batching the camera's view
    /// and every shadow view (ADR-0055), or replaying their memos.
    pub cull: f64,
    /// Writing the draw buffers, the lighting, image-based lighting and
    /// the particles.
    pub upload: f64,
    /// Recording the shadow passes.
    pub shadow: f64,
    /// Recording the main pass (meshes, terrain, sky and particles) and the
    /// see-through one.
    pub main: f64,
    /// Recording bloom and the tone map.
    pub post: f64,
    /// Recording the UI pass.
    pub ui: f64,
    /// Finishing the encoder and submitting it; in a window, presenting
    /// too, where a vsync'd surface usually waits for the display.
    pub submit: f64,
    /// In a window, acquiring the next surface frame (where some drivers
    /// wait for the display instead); `None` offscreen.
    pub acquire: Option<f64>,
    /// Offscreen, from submission until the pixels are back on the CPU:
    /// the GPU's whole frame plus the copy; `None` in a window.
    pub readback: Option<f64>,
    pub total: f64,
}

/// The main pass's GPU time split by what it draws, from timestamps
/// written inside the pass. Draws overlap on the GPU, so the split is
/// approximate; the pass's own time isn't.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct MainSections {
    /// Every mesh that isn't terrain or an impostor, skinned ones included.
    pub meshes: f64,
    pub terrain: f64,
    pub impostors: f64,
    pub sky: f64,
    pub particles: f64,
}

/// GPU milliseconds one frame's passes took, from timestamp queries at
/// each pass's start and end.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct GpuTimes {
    /// From the first timed pass's start to the last one's end, gaps
    /// between passes included.
    pub frame: f64,
    /// The GPU's culling (ADR-0085); `None` when the frame was culled on
    /// the CPU.
    pub cull: Option<f64>,
    /// Every shadow pass drawn, summed.
    pub shadow: f64,
    /// Each shadow view in `RenderStats::shadow`'s order (the sun's
    /// cascades nearest first, then local lights' views); `None` for a
    /// view whose layer already held its depth and wasn't drawn.
    pub shadow_views: Vec<Option<f64>>,
    /// Lights and decals into clusters (ADR-0109); `None` on a frame with
    /// neither a decal nor a light but the sun.
    pub clusters: Option<f64>,
    pub main: f64,
    /// `None` when the adapter can't write timestamps inside a pass.
    pub main_sections: Option<MainSections>,
    /// Ambient occlusion's passes (ADR-0105), summed; `None` when it's off.
    pub ambient_occlusion: Option<f64>,
    /// See-through surfaces and the particles sorted with them (ADR-0107),
    /// every pass summed; `None` on a frame without any.
    pub see_through: Option<f64>,
    /// View models (ADR-0122); left out of a frame without any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub view_models: Option<f64>,
    /// Picture-in-Picture magnified optic pass; left out of a frame without one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub optic: Option<f64>,
    /// Live water's grids stepped and laid out (ADR-0116), and its surface
    /// drawn, the latter part of `see_through` too. This and the next four
    /// are left out of a frame without any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub water_sim: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub water_surface: Option<f64>,
    /// Liquids' steps, sorting their particles, and finding their surface
    /// (ADR-0117).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub liquid_sim: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub liquid_sort: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub liquid_surface: Option<f64>,
    /// Fires' steps, finding their light, and drawing them (ADR-0130), the
    /// last part of `see_through` too; left out of a frame without any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub combustion_sim: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub combustion_light: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub combustion_draw: Option<f64>,
    /// `None` when bloom is off.
    pub bloom: Option<f64>,
    pub tonemap: f64,
    /// `None` with no text to draw.
    pub ui: Option<f64>,
}

/// One frame's times. `gpu` is `None` when the adapter has no timestamp
/// queries.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct FrameTiming {
    pub cpu: CpuTimes,
    pub gpu: Option<GpuTimes>,
}

/// A frame's total, CPU and GPU.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct FrameTotal {
    pub cpu: f64,
    pub gpu: Option<f64>,
}

/// `render`'s `stats.timing`: the times of `frames` frames of one world
/// rendered on one context, each value the median over the frames after
/// the first (or the first, when there's only one). The first frame
/// creates pipelines and uploads assets, so it's reported on its own.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RenderTiming {
    /// Frames rendered; the image is the last one's.
    pub frames: u32,
    /// Frames the medians are over.
    pub measured: u32,
    /// Whether every frame forgot what the views saw before (ADR-0075), as
    /// a moving camera does, so each redraws its shadow views and culls
    /// again; otherwise frames after the first replay what's unchanged.
    pub moving: bool,
    /// What the GPU times come from: `"passes"` (timestamps around each
    /// pass), `"sections"` (also inside the main pass), or `None` when GPU
    /// timing was turned off (`--no-gpu-times`) or the adapter has no
    /// timestamp queries; every GPU value is then `None`.
    pub gpu_timestamps: Option<&'static str>,
    pub cpu_ms: CpuTimes,
    pub gpu_ms: Option<GpuTimes>,
    pub first_frame_ms: FrameTotal,
    /// The fastest measured frame's totals, CPU and GPU each.
    pub min_frame_ms: FrameTotal,
}

impl RenderTiming {
    /// Summarises `frames` (at least one), rendered in order.
    pub fn summarise(
        frames: &[FrameTiming],
        moving: bool,
        gpu_timestamps: Option<&'static str>,
    ) -> Self {
        assert!(!frames.is_empty(), "at least one frame is timed");
        let measured = if frames.len() > 1 {
            &frames[1..]
        } else {
            frames
        };
        let cpu: Vec<&CpuTimes> = measured.iter().map(|f| &f.cpu).collect();
        let gpu: Vec<&GpuTimes> = measured.iter().filter_map(|f| f.gpu.as_ref()).collect();
        let min = |xs: &mut dyn Iterator<Item = f64>| xs.reduce(f64::min);
        RenderTiming {
            frames: frames.len() as u32,
            measured: measured.len() as u32,
            moving,
            gpu_timestamps: gpu_timestamps.filter(|_| !gpu.is_empty()),
            cpu_ms: CpuTimes::median(&cpu),
            gpu_ms: (!gpu.is_empty()).then(|| GpuTimes::median(&gpu)),
            first_frame_ms: FrameTotal {
                cpu: round_ms(frames[0].cpu.total),
                gpu: frames[0].gpu.as_ref().map(|g| round_ms(g.frame)),
            },
            min_frame_ms: FrameTotal {
                cpu: round_ms(min(&mut cpu.iter().map(|c| c.total)).unwrap_or_default()),
                gpu: min(&mut gpu.iter().map(|g| g.frame)).map(round_ms),
            },
        }
    }
}

/// The median of `values`, the mean of the middle two for an even count,
/// rounded to the microsecond (`round_ms`); `None` for none.
pub fn median(values: impl IntoIterator<Item = f64>) -> Option<f64> {
    let mut values: Vec<f64> = values.into_iter().collect();
    if values.is_empty() {
        return None;
    }
    values.sort_by(f64::total_cmp);
    let mid = values.len() / 2;
    Some(round_ms(match values.len() % 2 {
        1 => values[mid],
        _ => (values[mid - 1] + values[mid]) / 2.0,
    }))
}

/// Milliseconds rounded to the microsecond: finer than any timer here
/// resolves, and short enough to read.
pub fn round_ms(ms: f64) -> f64 {
    (ms * 1e3).round() / 1e3
}

/// The median of the values `field` has, `None` when none has one.
fn median_of<T>(items: &[&T], field: impl Fn(&T) -> Option<f64>) -> Option<f64> {
    median(items.iter().filter_map(|t| field(t)))
}

impl CpuTimes {
    /// Each step's median over `frames`.
    pub fn median(frames: &[&CpuTimes]) -> Self {
        let m = |f: fn(&CpuTimes) -> f64| median_of(frames, |c| Some(f(c))).unwrap_or_default();
        CpuTimes {
            extract: m(|c| c.extract),
            probes: m(|c| c.probes),
            prepare: m(|c| c.prepare),
            cull: m(|c| c.cull),
            upload: m(|c| c.upload),
            shadow: m(|c| c.shadow),
            main: m(|c| c.main),
            post: m(|c| c.post),
            ui: m(|c| c.ui),
            submit: m(|c| c.submit),
            acquire: median_of(frames, |c| c.acquire),
            readback: median_of(frames, |c| c.readback),
            total: m(|c| c.total),
        }
    }
}

impl GpuTimes {
    /// Each pass's median over `frames`, over the frames that drew it.
    pub fn median(frames: &[&GpuTimes]) -> Self {
        let m = |f: fn(&GpuTimes) -> f64| median_of(frames, |g| Some(f(g))).unwrap_or_default();
        let views = frames.iter().map(|g| g.shadow_views.len()).max();
        let sections: Vec<&MainSections> = frames
            .iter()
            .filter_map(|g| g.main_sections.as_ref())
            .collect();
        let s = |f: fn(&MainSections) -> f64| median_of(&sections, |s| Some(f(s))).unwrap();
        GpuTimes {
            frame: m(|g| g.frame),
            cull: median_of(frames, |g| g.cull),
            shadow: m(|g| g.shadow),
            shadow_views: (0..views.unwrap_or(0))
                .map(|i| median_of(frames, |g| g.shadow_views.get(i).copied().flatten()))
                .collect(),
            main: m(|g| g.main),
            main_sections: (!sections.is_empty()).then(|| MainSections {
                meshes: s(|s| s.meshes),
                terrain: s(|s| s.terrain),
                impostors: s(|s| s.impostors),
                sky: s(|s| s.sky),
                particles: s(|s| s.particles),
            }),
            ambient_occlusion: median_of(frames, |g| g.ambient_occlusion),
            clusters: median_of(frames, |g| g.clusters),
            see_through: median_of(frames, |g| g.see_through),
            view_models: median_of(frames, |g| g.view_models),
            optic: median_of(frames, |g| g.optic),
            water_sim: median_of(frames, |g| g.water_sim),
            water_surface: median_of(frames, |g| g.water_surface),
            liquid_sim: median_of(frames, |g| g.liquid_sim),
            liquid_sort: median_of(frames, |g| g.liquid_sort),
            liquid_surface: median_of(frames, |g| g.liquid_surface),
            combustion_sim: median_of(frames, |g| g.combustion_sim),
            combustion_light: median_of(frames, |g| g.combustion_light),
            combustion_draw: median_of(frames, |g| g.combustion_draw),
            bloom: median_of(frames, |g| g.bloom),
            tonemap: m(|g| g.tonemap),
            ui: median_of(frames, |g| g.ui),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(total: f64, gpu: Option<f64>) -> FrameTiming {
        FrameTiming {
            cpu: CpuTimes {
                total,
                extract: total / 2.0,
                readback: Some(1.0),
                ..CpuTimes::default()
            },
            gpu: gpu.map(|frame| GpuTimes {
                frame,
                shadow_views: vec![Some(frame / 4.0), None],
                ..GpuTimes::default()
            }),
        }
    }

    #[test]
    fn the_median_is_the_middle_value_or_the_mean_of_the_middle_two() {
        assert_eq!(median([3.0, 1.0, 2.0]), Some(2.0));
        assert_eq!(median([4.0, 1.0, 2.0, 3.0]), Some(2.5));
        assert_eq!(median([]), None);
    }

    #[test]
    fn the_first_frame_is_reported_apart_from_the_median_of_the_rest() {
        let frames = [
            frame(100.0, Some(50.0)),
            frame(4.0, Some(2.0)),
            frame(2.0, Some(1.0)),
            frame(3.0, Some(3.0)),
        ];
        let t = RenderTiming::summarise(&frames, false, Some("passes"));
        assert_eq!((t.frames, t.measured), (4, 3));
        assert_eq!(t.cpu_ms.total, 3.0);
        assert_eq!(t.cpu_ms.extract, 1.5);
        assert_eq!(t.cpu_ms.readback, Some(1.0));
        assert_eq!(t.cpu_ms.acquire, None);
        let gpu = t.gpu_ms.unwrap();
        assert_eq!(gpu.frame, 2.0);
        assert_eq!(gpu.shadow_views, vec![Some(0.5), None]);
        assert_eq!(t.first_frame_ms.cpu, 100.0);
        assert_eq!(t.first_frame_ms.gpu, Some(50.0));
        assert_eq!(t.min_frame_ms.cpu, 2.0);
        assert_eq!(t.min_frame_ms.gpu, Some(1.0));
        assert_eq!(t.gpu_timestamps, Some("passes"));
    }

    #[test]
    fn one_frame_is_its_own_median() {
        let t = RenderTiming::summarise(&[frame(7.0, Some(5.0))], true, Some("sections"));
        assert_eq!((t.frames, t.measured), (1, 1));
        assert_eq!(t.cpu_ms.total, 7.0);
        assert_eq!(t.min_frame_ms.cpu, 7.0);
        assert!(t.moving);
    }

    #[test]
    fn without_timestamp_queries_every_gpu_value_is_null() {
        let t = RenderTiming::summarise(&[frame(7.0, None), frame(6.0, None)], false, None);
        let json = serde_json::to_value(&t).unwrap();
        assert_eq!(json["gpu_ms"], serde_json::Value::Null);
        assert_eq!(json["gpu_timestamps"], serde_json::Value::Null);
        assert_eq!(json["first_frame_ms"]["gpu"], serde_json::Value::Null);
        assert_eq!(json["min_frame_ms"]["gpu"], serde_json::Value::Null);
        assert_eq!(json["cpu_ms"]["total"], 6.0);
        // Even if the context claimed a source, no frame had GPU times.
        let t = RenderTiming::summarise(&[frame(7.0, None)], false, Some("passes"));
        assert_eq!(t.gpu_timestamps, None);
    }
}
