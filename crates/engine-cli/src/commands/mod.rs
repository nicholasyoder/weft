//! The CLI's side of each operation: a request built from the parsed
//! arguments goes to its `Game` operation (`crate::ops`), and the response
//! is printed, as JSON under `--format json` or lines for a human, with the
//! exit code (ADR-0081). Nothing here checks an argument or builds the
//! JSON: the operation does, for the CLI and MCP alike.

use std::io::{self, Write};
use std::process::ExitCode;

use crate::diagnostics::CliError;
use crate::ops::Response;

pub mod import;
pub mod inspect;
pub mod mix;
pub mod package;
pub mod play;
pub mod render;
pub mod replay;
pub mod run;
pub mod test;

#[derive(Copy, Clone, PartialEq, Eq, clap::ValueEnum)]
pub enum OutputFormat {
    Human,
    Json,
}

impl OutputFormat {
    pub fn is_json(self) -> bool {
        self == OutputFormat::Json
    }
}

/// Writes `text` to stdout and flushes it. Returns `false` when the output
/// pipe closed (`BrokenPipe`), so a CLI piped to `head` exits quietly rather
/// than panicking into `INTERNAL_PANIC` (hiker P10).
pub(crate) fn write_stdout(text: &str) -> bool {
    let mut out = io::stdout().lock();
    match out.write_all(text.as_bytes()).and_then(|()| out.flush()) {
        Ok(()) => true,
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => false,
        Err(e) => panic!("failed printing to stdout: {e}"),
    }
}

/// Like [`write_stdout`], with a trailing newline.
pub(crate) fn writeln_stdout(text: &str) -> bool {
    let mut out = io::stdout().lock();
    match out
        .write_all(text.as_bytes())
        .and_then(|()| out.write_all(b"\n"))
        .and_then(|()| out.flush())
    {
        Ok(()) => true,
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => false,
        Err(e) => panic!("failed printing to stdout: {e}"),
    }
}

/// Writes `line` to stderr, ignoring a closed pipe so reporting an error or
/// warning can't itself panic.
pub(crate) fn writeln_stderr(line: &str) {
    let _ = writeln!(io::stderr().lock(), "{line}");
}

/// How a command prints a response.
pub(crate) enum Print<R> {
    /// The JSON on one line under `--format json`, else these lines for a
    /// human.
    JsonOr(fn(&R) -> String),
    /// The JSON, pretty-printed, whatever the format: `inspect` and
    /// `replay`, whose output is the dump.
    PrettyJson,
}

/// Prints an operation's outcome: the response on stdout as `print` says,
/// or the error on stderr. Fails the process on an error or a response
/// that didn't pass; exits quietly when stdout closes (`BrokenPipe`).
pub(crate) fn finish<R: Response>(
    result: Result<R, CliError>,
    format: OutputFormat,
    print: Print<R>,
) -> ExitCode {
    match result {
        Ok(response) => {
            let passed = response.passed();
            let text = match print {
                Print::JsonOr(human) if !format.is_json() => human(&response),
                Print::JsonOr(_) => response.into_json().to_string(),
                Print::PrettyJson => serde_json::to_string_pretty(&response.into_json())
                    .expect("a JSON value serializes"),
            };
            if !writeln_stdout(&text) {
                return ExitCode::SUCCESS;
            }
            if passed {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(e) => {
            e.print(format.is_json());
            ExitCode::FAILURE
        }
    }
}
