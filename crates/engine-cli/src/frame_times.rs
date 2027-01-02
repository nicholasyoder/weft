//! `play`'s frame-time readout (ADR-0075): each frame's wall-clock time
//! and simulation time, and the renderer's CPU and GPU times as they
//! arrive, summarised once a second on stderr (`--frame-times`) and for
//! the session in the exit report's `frame_times`.

use std::collections::VecDeque;

use engine_render::{median, round_ms, CpuTimes, FrameTiming, GpuTimes};
use serde::Serialize;

/// Frames the exit summary covers: the last five minutes at 60 Hz.
const KEPT: usize = 18_000;

/// One presented frame's wall-clock and simulation milliseconds.
#[derive(Debug, Clone, Copy)]
struct Frame {
    /// Since the previous frame began.
    wall: f64,
    /// Running the ticks this frame was due.
    sim: f64,
}

/// What `play` has measured.
#[derive(Debug, Default)]
pub struct FrameTimeLog {
    frames: VecDeque<Frame>,
    rendered: VecDeque<FrameTiming>,
    /// Frames since the last `line`.
    new_frames: usize,
    new_rendered: usize,
    /// Frames ever measured; the first (which uploads every asset) isn't
    /// kept.
    seen: u64,
    seen_rendered: u64,
}

/// Percentiles of a frame time, in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Spread {
    pub median: f64,
    pub p95: f64,
    pub max: f64,
}

/// `play`'s `frame_times`: medians over the session's frames after the
/// first (its last [`KEPT`] at most).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FrameTimesSummary {
    /// Frames presented and measured.
    pub frames: usize,
    /// Frames a second, from the median frame.
    pub fps: f64,
    /// Wall-clock milliseconds from one frame to the next: everything,
    /// waiting for the display included.
    pub frame_ms: Spread,
    /// Milliseconds running each frame's due ticks (systems, physics,
    /// scripts), median.
    pub sim_ms: f64,
    /// The renderer's CPU milliseconds per step, medians.
    pub cpu_ms: Option<CpuTimes>,
    /// GPU milliseconds per pass, medians over the frames timed on the
    /// GPU; `None` without timestamp queries.
    pub gpu_ms: Option<GpuTimes>,
    /// `"passes"`, `"sections"` or `None` (`RenderTiming::gpu_timestamps`).
    pub gpu_timestamps: Option<&'static str>,
}

impl FrameTimeLog {
    /// A frame began `wall` ms after the last one, and ran its ticks in
    /// `sim` ms.
    pub fn frame(&mut self, wall: f64, sim: f64) {
        self.seen += 1;
        if self.seen == 1 {
            return;
        }
        push(&mut self.frames, Frame { wall, sim });
        self.new_frames += 1;
    }

    /// The renderer's times of frames whose GPU work has finished.
    pub fn rendered(&mut self, timings: Vec<FrameTiming>) {
        for timing in timings {
            self.seen_rendered += 1;
            if self.seen_rendered == 1 {
                continue;
            }
            push(&mut self.rendered, timing);
            self.new_rendered += 1;
        }
    }

    /// One line on the frames since the last call, `None` if there were
    /// none: the frame rate, then CPU and GPU milliseconds (medians).
    pub fn line(&mut self) -> Option<String> {
        let frames = last(&self.frames, self.new_frames);
        let rendered = last(&self.rendered, self.new_rendered);
        self.new_frames = 0;
        self.new_rendered = 0;
        let summary = summarise(&frames, &rendered, None)?;
        let mut line = format!(
            "frame-times: {:.1} fps, frame {:.1} ms (p95 {:.1}, max {:.1}) | cpu: sim {:.2}",
            summary.fps,
            summary.frame_ms.median,
            summary.frame_ms.p95,
            summary.frame_ms.max,
            summary.sim_ms,
        );
        if let Some(c) = &summary.cpu_ms {
            line += &format!(
                ", render {:.2} (extract {:.2}, cull {:.2}, encode {:.2}, acquire {:.2}, submit+present {:.2})",
                c.total,
                c.extract,
                c.cull,
                c.shadow + c.main + c.post + c.ui,
                c.acquire.unwrap_or_default(),
                c.submit,
            );
        }
        if let Some(g) = &summary.gpu_ms {
            line += &format!(" | gpu {:.2}: ", g.frame);
            if let Some(cull) = g.cull {
                line += &format!("cull {cull:.2}, ");
            }
            line += &format!("shadow {:.2}, main {:.2}", g.shadow, g.main);
            if let Some(s) = &g.main_sections {
                line += &format!(
                    " (meshes {:.2}, terrain {:.2}, impostors {:.2}, sky {:.2}, particles {:.2})",
                    s.meshes, s.terrain, s.impostors, s.sky, s.particles
                );
            }
            if let Some(ao) = g.ambient_occlusion {
                line += &format!(", ambient occlusion {ao:.2}");
            }
            if let Some(clusters) = g.clusters {
                line += &format!(", clusters {clusters:.2}");
            }
            if let Some(see_through) = g.see_through {
                line += &format!(", see-through {see_through:.2}");
            }
            if let Some(view_models) = g.view_models {
                line += &format!(", view models {view_models:.2}");
            }
            if let Some(sim) = g.water_sim {
                line += &format!(", water sim {sim:.2}");
            }
            if let Some(sim) = g.liquid_sim {
                let sort = g.liquid_sort.unwrap_or_default();
                let surface = g.liquid_surface.unwrap_or_default();
                line += &format!(", liquid {sim:.2} (sort {sort:.2}, surface {surface:.2})");
            }
            if let Some(sim) = g.combustion_sim {
                let light = g.combustion_light.unwrap_or_default();
                let draw = g.combustion_draw.unwrap_or_default();
                line += &format!(", fire {sim:.2} (light {light:.2}, drawn {draw:.2})");
            }
            if let Some(surface) = g.water_surface {
                line += &format!(", water surface {surface:.2}");
            }
            if let Some(bloom) = g.bloom {
                line += &format!(", bloom {bloom:.2}");
            }
            line += &format!(", tonemap {:.2}", g.tonemap);
        }
        Some(line)
    }

    /// The session's summary, `None` before a second frame.
    pub fn summary(&self, gpu_timestamps: Option<&'static str>) -> Option<FrameTimesSummary> {
        let frames: Vec<Frame> = self.frames.iter().copied().collect();
        let rendered: Vec<&FrameTiming> = self.rendered.iter().collect();
        summarise(&frames, &rendered, gpu_timestamps)
    }
}

fn push<T>(queue: &mut VecDeque<T>, item: T) {
    if queue.len() == KEPT {
        queue.pop_front();
    }
    queue.push_back(item);
}

/// The last `n` of `queue`.
fn last<T: Clone>(queue: &VecDeque<T>, n: usize) -> Vec<T> {
    queue
        .iter()
        .skip(queue.len().saturating_sub(n))
        .cloned()
        .collect()
}

fn summarise<F: std::borrow::Borrow<FrameTiming>>(
    frames: &[Frame],
    rendered: &[F],
    gpu_timestamps: Option<&'static str>,
) -> Option<FrameTimesSummary> {
    let mut walls: Vec<f64> = frames.iter().map(|f| f.wall).collect();
    walls.sort_by(f64::total_cmp);
    let median_wall = median(walls.iter().copied())?;
    let p95 = walls[((walls.len() as f64 * 0.95).ceil() as usize).clamp(1, walls.len()) - 1];
    let cpu: Vec<&CpuTimes> = rendered.iter().map(|r| &r.borrow().cpu).collect();
    let gpu: Vec<&GpuTimes> = rendered
        .iter()
        .filter_map(|r| r.borrow().gpu.as_ref())
        .collect();
    Some(FrameTimesSummary {
        frames: frames.len(),
        fps: if median_wall > 0.0 {
            round_ms(1000.0 / median_wall)
        } else {
            0.0
        },
        frame_ms: Spread {
            median: median_wall,
            p95: round_ms(p95),
            max: round_ms(*walls.last().unwrap()),
        },
        sim_ms: median(frames.iter().map(|f| f.sim)).unwrap_or_default(),
        cpu_ms: (!cpu.is_empty()).then(|| CpuTimes::median(&cpu)),
        gpu_ms: (!gpu.is_empty()).then(|| GpuTimes::median(&gpu)),
        gpu_timestamps: gpu_timestamps.filter(|_| !gpu.is_empty()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn timing(total: f64, gpu: Option<f64>) -> FrameTiming {
        FrameTiming {
            cpu: CpuTimes {
                total,
                ..CpuTimes::default()
            },
            gpu: gpu.map(|frame| GpuTimes {
                frame,
                main: frame,
                ..GpuTimes::default()
            }),
        }
    }

    #[test]
    fn the_first_frame_is_left_out_and_the_rest_summarised() {
        let mut log = FrameTimeLog::default();
        assert!(log.summary(None).is_none());
        // The first frame, uploading everything, then twenty at ~60 Hz
        // with one long one.
        log.frame(900.0, 50.0);
        for i in 0..20 {
            log.frame(if i == 7 { 40.0 } else { 16.0 }, 1.0);
        }
        log.rendered(vec![timing(500.0, Some(300.0)), timing(5.0, Some(9.0))]);
        log.rendered(vec![timing(7.0, Some(11.0)), timing(6.0, None)]);
        let s = log.summary(Some("sections")).unwrap();
        assert_eq!(s.frames, 20);
        assert_eq!(s.frame_ms.median, 16.0);
        assert_eq!(s.frame_ms.max, 40.0);
        assert_eq!(s.frame_ms.p95, 16.0);
        assert_eq!(s.fps, 62.5);
        assert_eq!(s.sim_ms, 1.0);
        assert_eq!(s.cpu_ms.unwrap().total, 6.0);
        assert_eq!(s.gpu_ms.as_ref().unwrap().frame, 10.0);
        assert_eq!(s.gpu_timestamps, Some("sections"));
    }

    #[test]
    fn a_line_covers_the_frames_since_the_last_one() {
        let mut log = FrameTimeLog::default();
        log.frame(0.0, 0.0);
        log.frame(20.0, 2.0);
        log.rendered(vec![timing(1.0, None), timing(3.0, Some(4.0))]);
        let line = log.line().unwrap();
        assert!(
            line.starts_with("frame-times: 50.0 fps, frame 20.0 ms"),
            "{line}"
        );
        assert!(line.contains("render 3.00"), "{line}");
        assert!(line.contains("gpu 4.00: shadow 0.00, main 4.00"), "{line}");
        assert!(log.line().is_none());
        log.frame(10.0, 1.0);
        let line = log.line().unwrap();
        assert!(line.starts_with("frame-times: 100.0 fps"), "{line}");
        assert!(!line.contains("gpu"), "{line}");
    }

    #[test]
    fn without_timestamp_queries_the_gpu_times_are_null() {
        let mut log = FrameTimeLog::default();
        for _ in 0..3 {
            log.frame(16.0, 1.0);
        }
        log.rendered(vec![timing(5.0, None), timing(5.0, None)]);
        let json = serde_json::to_value(log.summary(None).unwrap()).unwrap();
        assert_eq!(json["gpu_ms"], serde_json::Value::Null);
        assert_eq!(json["gpu_timestamps"], serde_json::Value::Null);
        assert_eq!(json["cpu_ms"]["total"], 5.0);
        assert_eq!(json["cpu_ms"]["readback"], serde_json::Value::Null);
    }
}
