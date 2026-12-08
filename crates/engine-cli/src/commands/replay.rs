use std::process::ExitCode;

use crate::commands::{finish, OutputFormat, Print};
use crate::ops::ReplayRequest;

pub fn run(game: &crate::Game, request: ReplayRequest, format: OutputFormat) -> ExitCode {
    finish(game.replay_op(request), format, Print::PrettyJson)
}
