use std::path::Path;
use std::process::ExitCode;

use crate::commands::OutputFormat;

#[allow(clippy::too_many_arguments)]
pub fn run(
    game: &crate::Game,
    scene: &Path,
    seed: u64,
    assets_dir: &Path,
    width: u32,
    height: u32,
    max_ticks: Option<u64>,
    format: OutputFormat,
) -> ExitCode {
    let result = game.play(
        scene,
        seed,
        assets_dir,
        width,
        height,
        wgpu::Backends::PRIMARY,
        max_ticks,
    );

    match result {
        Ok(summary) => {
            if format.is_json() {
                println!(
                    "{}",
                    serde_json::json!({
                        "status": "ok",
                        "scene": scene.display().to_string(),
                        "dropped_sounds": summary.dropped_sounds,
                    })
                );
            } else {
                println!("'{}' exited cleanly", scene.display());
                if summary.dropped_sounds > 0 {
                    println!("the audio device dropped {} sounds", summary.dropped_sounds);
                }
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            e.print(format.is_json());
            ExitCode::FAILURE
        }
    }
}
