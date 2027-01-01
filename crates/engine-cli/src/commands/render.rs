use std::process::ExitCode;

use crate::commands::{finish, OutputFormat, Print};
use crate::ops::{RenderRequest, RenderResponse};

pub fn run(game: &crate::Game, request: RenderRequest, format: OutputFormat) -> ExitCode {
    finish(
        game.render_op(request),
        format,
        Print::JsonOr(|r: &RenderResponse| {
            let stats = &r.report.stats;
            let sequence = r.sequence.as_ref().map(|s| {
                let (frames, fps) = (s.frames, s.fps);
                let files = s
                    .files
                    .iter()
                    .map(|f| format!(" as '{f}'"))
                    .collect::<String>();
                format!("{frames} frames{files}, {fps:.3} a second; the last: ")
            });
            format!(
                "rendered '{}' ({}x{}) to '{}': {}{} drawables in {} draws ({} culled), {} shadow draws over {} views\n{}",
                r.scene.display(),
                r.width,
                r.height,
                r.to.display(),
                sequence.unwrap_or_default(),
                stats.drawables,
                stats.main.draws,
                stats.main.culled,
                stats.shadow.draws,
                stats.shadow.views,
                timing_line(&r.report.timing),
            )
        }),
    )
}

/// `render`'s human-readable times: the measured frames' medians.
fn timing_line(t: &engine_render::RenderTiming) -> String {
    let c = &t.cpu_ms;
    let mut line = format!(
        "frame time over {} of {} frames{}: cpu {:.2} ms (extract {:.2}, probes {:.2}, prepare {:.2}, cull {:.2}, upload {:.2}, encode {:.2}, readback {:.2})",
        t.measured,
        t.frames,
        if t.moving { ", moving" } else { "" },
        c.total,
        c.extract,
        c.probes,
        c.prepare,
        c.cull,
        c.upload,
        c.shadow + c.main + c.post + c.ui,
        c.readback.unwrap_or_default(),
    );
    match &t.gpu_ms {
        Some(g) => {
            line += &format!(
                "; gpu {:.2} ms (shadow {:.2}, main {:.2}",
                g.frame, g.shadow, g.main
            );
            if let Some(s) = &g.main_sections {
                line += &format!(
                    " [meshes {:.2}, terrain {:.2}, impostors {:.2}, sky {:.2}, particles {:.2}]",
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
            if let Some(surface) = g.water_surface {
                line += &format!(", water surface {surface:.2}");
            }
            if let Some(bloom) = g.bloom {
                line += &format!(", bloom {bloom:.2}");
            }
            line += &format!(", tonemap {:.2})", g.tonemap);
        }
        None => line += "; gpu not timed (--no-gpu-times, or no timestamp queries)",
    }
    line
}
