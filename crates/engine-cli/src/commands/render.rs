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
    width: u32,
    height: u32,
    format: OutputFormat,
) -> ExitCode {
    if ticks == 0 {
        crate::diagnostics::CliError::invalid_ticks(ticks).print(format.is_json());
        return ExitCode::FAILURE;
    }

    match game.render_scene(scene, seed, ticks, width, height, assets_dir, to) {
        Ok(stats) => {
            if format.is_json() {
                println!(
                    "{}",
                    serde_json::json!({
                        "status": "ok",
                        "scene": scene.display().to_string(),
                        "to": to.display().to_string(),
                        "width": width,
                        "height": height,
                        "stats": stats,
                    })
                );
            } else {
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
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            e.print(format.is_json());
            ExitCode::FAILURE
        }
    }
}
