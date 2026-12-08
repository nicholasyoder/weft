use std::path::Path;
use std::process::ExitCode;

use crate::commands::OutputFormat;
use crate::diagnostics::CliError;

pub fn run(
    input: &Path,
    assets_dir: &Path,
    out: Option<&Path>,
    options: &crate::ImportOptions,
    format: OutputFormat,
) -> ExitCode {
    let result = match crate::import_asset_with(input, assets_dir, options) {
        Ok(result) => result,
        Err(e) => {
            e.print(format.is_json());
            return ExitCode::FAILURE;
        }
    };
    let fragment = &result.fragment;

    if let Some(out) = out {
        if let Err(source) = std::fs::write(out, fragment) {
            CliError::import_write_failed(out, &source).print(format.is_json());
            return ExitCode::FAILURE;
        }
    }

    if format.is_json() {
        // The same object `weft_import` returns (ADR-0007), plus `out`.
        let mut json = result.to_json(input, assets_dir);
        json["out"] = serde_json::json!(out.map(|p| p.display().to_string()));
        println!("{json}");
    } else if let Some(out) = out {
        println!("imported '{}' -> '{}'", input.display(), out.display());
    } else {
        print!("{fragment}");
    }
    ExitCode::SUCCESS
}
