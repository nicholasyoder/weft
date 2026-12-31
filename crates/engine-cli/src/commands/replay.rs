use std::io::{self, BufWriter, Write};
use std::ops::ControlFlow;
use std::process::ExitCode;

use crate::commands::OutputFormat;
use crate::ops::ReplayRequest;

/// Prints `{world}` or `{snapshots}` as pretty JSON, each snapshot as it's
/// taken: the bytes `weft_replay`'s answer would print as, without holding
/// more than one. A run that fails partway has printed those before it, and
/// exits with the error like any other.
pub fn run(game: &crate::Game, request: ReplayRequest, format: OutputFormat) -> ExitCode {
    let mut out = BufWriter::new(io::stdout());
    let mut printed = 0u64;
    let mut write_error = None;
    let result = game.replay_each(request, &mut |snapshot| {
        let before = if printed == 0 {
            "{\n  \"snapshots\": [\n    "
        } else {
            ",\n    "
        };
        printed += 1;
        match write_nested(&mut out, before, &snapshot, "    ") {
            Ok(()) => ControlFlow::Continue(()),
            Err(e) => {
                write_error = Some(e);
                ControlFlow::Break(())
            }
        }
    });
    let world = match result {
        Ok(world) => world,
        Err(e) => {
            let _ = out.flush();
            e.print(format.is_json());
            return ExitCode::FAILURE;
        }
    };
    let written = match (write_error, world) {
        (Some(e), _) => Err(e),
        (None, Some(world)) => write_nested(&mut out, "{\n  \"world\": ", &world, "  ")
            .and_then(|()| out.write_all(b"\n}\n")),
        (None, None) => out.write_all(b"\n  ]\n}\n"),
    }
    .and_then(|()| out.flush());
    match written {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
        Err(e) => panic!("failed printing to stdout: {e}"),
    }
}

/// Writes `before`, then `value` as pretty JSON whose lines after the first
/// are indented by `indent`, as it would print inside an object.
fn write_nested(
    out: &mut impl Write,
    before: &str,
    value: &serde_json::Value,
    indent: &str,
) -> io::Result<()> {
    out.write_all(before.as_bytes())?;
    let text = serde_json::to_string_pretty(value).expect("a JSON value serializes");
    // A string's own newlines are escaped, so each one here ends a line.
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            writeln!(out)?;
            out.write_all(indent.as_bytes())?;
        }
        out.write_all(line.as_bytes())?;
    }
    Ok(())
}
