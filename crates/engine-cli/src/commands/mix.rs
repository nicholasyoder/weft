use std::process::ExitCode;

use crate::commands::{finish, OutputFormat, Print};
use crate::ops::{MixRequest, MixResponse};

pub fn run(game: &crate::Game, request: MixRequest, format: OutputFormat) -> ExitCode {
    finish(
        game.mix_op(request),
        format,
        Print::JsonOr(|r: &MixResponse| {
            println!(
                "mixed '{}' ({} ticks @ {}Hz) to '{}'",
                r.scene.display(),
                r.ticks,
                r.sample_rate,
                r.to.display()
            );
        }),
    )
}
