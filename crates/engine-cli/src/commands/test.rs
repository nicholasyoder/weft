use std::process::ExitCode;

use crate::commands::{finish, OutputFormat, Print};
use crate::ops::{TestRequest, TestResponse};

pub fn run(game: &crate::Game, request: TestRequest, format: OutputFormat) -> ExitCode {
    finish(game.test_op(request), format, Print::JsonOr(human))
}

fn human(response: &TestResponse) -> String {
    match response {
        TestResponse::Pass {
            source,
            seed,
            ticks,
            ..
        } => format!("PASS: '{source}' is deterministic over {ticks} ticks at seed {seed}"),
        TestResponse::Fail { failure, .. } => format!(
            "FAIL: '{}' is NOT deterministic — two runs with the same seed produced different world state",
            failure.source
        ),
    }
}
