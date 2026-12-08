//! The CLI's side of each operation: a request built from the parsed
//! arguments goes to its `Game` operation (`crate::ops`), and the response
//! is printed, as JSON under `--format json` or lines for a human, with the
//! exit code (ADR-0081). Nothing here checks an argument or builds the
//! JSON: the operation does, for the CLI and MCP alike.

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

/// How a command prints a response.
pub(crate) enum Print<R> {
    /// The JSON on one line under `--format json`, else these lines for a
    /// human.
    JsonOr(fn(&R)),
    /// The JSON, pretty-printed, whatever the format: `inspect` and
    /// `replay`, whose output is the dump.
    PrettyJson,
}

/// Prints an operation's outcome: the response on stdout as `print` says,
/// or the error on stderr. Fails the process on an error or a response
/// that didn't pass.
pub(crate) fn finish<R: Response>(
    result: Result<R, CliError>,
    format: OutputFormat,
    print: Print<R>,
) -> ExitCode {
    match result {
        Ok(response) => {
            let passed = response.passed();
            match print {
                Print::JsonOr(human) if !format.is_json() => human(&response),
                Print::JsonOr(_) => println!("{}", response.into_json()),
                Print::PrettyJson => println!(
                    "{}",
                    serde_json::to_string_pretty(&response.into_json())
                        .expect("a JSON value serializes")
                ),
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
