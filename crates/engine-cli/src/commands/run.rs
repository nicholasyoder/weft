use std::process::ExitCode;

use crate::commands::{finish, OutputFormat, Print};
use crate::ops::{RunRequest, RunResponse};

pub fn run(game: &crate::Game, request: RunRequest, watch: bool, format: OutputFormat) -> ExitCode {
    if watch {
        return crate::watch::run(game, request, format);
    }
    finish(
        game.run_op(request),
        format,
        Print::JsonOr(|r: &RunResponse| {
            println!(
                "ran '{}' for {} ticks at seed {}",
                r.scene.display(),
                r.ticks,
                r.seed
            );
        }),
    )
}
