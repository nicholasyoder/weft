use std::path::Path;
use std::process::ExitCode;

use crate::commands::{writeln_stdout, OutputFormat};
use crate::diagnostics::CliError;
use crate::package::PackageOptions;

/// `<game> package`: packages this running binary with `scene` (ADR-0044).
pub fn run(
    game: &crate::Game,
    scene: &Path,
    out: &Path,
    assets_dir: &Path,
    notes: Option<&Path>,
    allow_debug: bool,
    format: OutputFormat,
) -> ExitCode {
    let binary = match std::env::current_exe() {
        Ok(binary) => binary,
        Err(e) => {
            CliError::package_io("locate", Path::new("<current executable>"), &e)
                .print(format.is_json());
            return ExitCode::FAILURE;
        }
    };
    let options = PackageOptions {
        scene,
        assets_dir,
        out,
        binary: &binary,
        release: !cfg!(debug_assertions),
        allow_debug,
        notes,
    };
    match game.package(&options) {
        Ok(report) => {
            if format.is_json() {
                let mut json = serde_json::to_value(&report).expect("the report serializes");
                json["status"] = "ok".into();
                writeln_stdout(&json.to_string());
            } else {
                writeln_stdout(&format!(
                    "packaged '{}' ({} build) into '{}': {} prefab file(s), {} script(s), {} asset(s), {:.1} MB; run '{}'",
                    report.game,
                    report.profile,
                    report.out,
                    report.prefab_files.len(),
                    report.scripts.len(),
                    report.assets.len(),
                    report.bytes as f64 / 1_000_000.0,
                    out.join(&report.binary).display(),
                ));
            }
            ExitCode::SUCCESS
        }
        Err(e) => {
            e.print(format.is_json());
            ExitCode::FAILURE
        }
    }
}
