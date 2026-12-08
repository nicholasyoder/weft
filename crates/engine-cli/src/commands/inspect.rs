use std::process::ExitCode;

use crate::commands::{finish, OutputFormat, Print};
use crate::ops::InspectRequest;

pub fn run(game: &crate::Game, request: InspectRequest, format: OutputFormat) -> ExitCode {
    finish(game.inspect_op(request), format, Print::PrettyJson)
}
