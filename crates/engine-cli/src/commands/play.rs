use std::path::Path;
use std::process::ExitCode;

use crate::commands::{writeln_stdout, OutputFormat};

#[allow(clippy::too_many_arguments)]
pub fn run(
    game: &crate::Game,
    scene: &Path,
    seed: u64,
    assets_dir: &Path,
    (width, height): (u32, u32),
    max_ticks: Option<u64>,
    frame_times: (bool, bool),
    detail: &crate::ops::DetailParam,
    format: OutputFormat,
) -> ExitCode {
    let result = detail.detail().and_then(|detail| {
        game.play(
            scene,
            seed,
            assets_dir,
            width,
            height,
            wgpu::Backends::PRIMARY,
            max_ticks,
            frame_times,
            detail,
        )
    });

    match result {
        Ok(summary) => {
            if format.is_json() {
                writeln_stdout(
                    &serde_json::json!({
                        "status": "ok",
                        "scene": scene.display().to_string(),
                        "dropped_sounds": summary.dropped_sounds,
                        "frame_times": summary.frame_times,
                    })
                    .to_string(),
                );
            } else {
                let mut lines = vec![format!("'{}' exited cleanly", scene.display())];
                if let Some(t) = &summary.frame_times {
                    lines.push(format!(
                        "{} frames, median {:.1} ms ({:.1} fps), p95 {:.1} ms, max {:.1} ms",
                        t.frames, t.frame_ms.median, t.fps, t.frame_ms.p95, t.frame_ms.max
                    ));
                }
                if summary.dropped_sounds > 0 {
                    lines.push(format!(
                        "the audio device dropped {} sounds",
                        summary.dropped_sounds
                    ));
                }
                writeln_stdout(&lines.join("\n"));
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            e.print(format.is_json());
            ExitCode::FAILURE
        }
    }
}
