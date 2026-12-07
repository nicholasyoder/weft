use std::path::Path;
use std::process::ExitCode;

use crate::commands::OutputFormat;

#[allow(clippy::too_many_arguments)]
pub fn run(
    game: &crate::Game,
    scene: &Path,
    to: &Path,
    assets_dir: &Path,
    seed: u64,
    ticks: u64,
    (width, height): (u32, u32),
    repeat: engine_render::FrameRepeat,
    format: OutputFormat,
) -> ExitCode {
    if ticks == 0 {
        crate::diagnostics::CliError::invalid_ticks(ticks).print(format.is_json());
        return ExitCode::FAILURE;
    }

    let size = (width, height);
    match game.render_scene_timed(scene, seed, ticks, size, assets_dir, to, repeat) {
        Ok(report) => {
            if format.is_json() {
                println!(
                    "{}",
                    serde_json::json!({
                        "status": "ok",
                        "scene": scene.display().to_string(),
                        "to": to.display().to_string(),
                        "width": width,
                        "height": height,
                        "stats": report,
                    })
                );
            } else {
                let stats = &report.stats;
                println!(
                    "rendered '{}' ({width}x{height}) to '{}': {} drawables in {} draws ({} culled), {} shadow draws over {} views",
                    scene.display(),
                    to.display(),
                    stats.drawables,
                    stats.main.draws,
                    stats.main.culled,
                    stats.shadow.draws,
                    stats.shadow.views,
                );
                println!("{}", timing_line(&report.timing));
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            e.print(format.is_json());
            ExitCode::FAILURE
        }
    }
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
            if let Some(bloom) = g.bloom {
                line += &format!(", bloom {bloom:.2}");
            }
            line += &format!(", tonemap {:.2})", g.tonemap);
        }
        None => line += "; gpu not timed (--no-gpu-times, or no timestamp queries)",
    }
    line
}
