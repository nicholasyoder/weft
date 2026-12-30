use std::path::Path;
use std::process::ExitCode;

use crate::commands::{write_stdout, writeln_stdout, OutputFormat};
use crate::diagnostics::CliError;
use crate::ops::{ImportRequest, Response};

/// `import`, plus the CLI's own `--out`: the fragment written to a file
/// (ADR-0007), its path added to the JSON as `out`.
pub fn run(
    game: &crate::Game,
    request: ImportRequest,
    out: Option<&Path>,
    format: OutputFormat,
) -> ExitCode {
    let response = match game.import_op(request) {
        Ok(response) => response,
        Err(e) => {
            e.print(format.is_json());
            return ExitCode::FAILURE;
        }
    };

    if let Some(out) = out {
        if let Err(source) = std::fs::write(out, &response.result.fragment) {
            CliError::import_write_failed(out, &source).print(format.is_json());
            return ExitCode::FAILURE;
        }
    }

    if format.is_json() {
        let mut json = response.into_json();
        json["out"] = serde_json::json!(out.map(|p| p.display().to_string()));
        writeln_stdout(&json.to_string());
    } else if let Some(out) = out {
        writeln_stdout(&format!(
            "imported '{}' -> '{}'",
            response.input.display(),
            out.display()
        ));
    } else {
        write_stdout(&response.result.fragment);
    }
    ExitCode::SUCCESS
}
