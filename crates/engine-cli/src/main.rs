use std::process::ExitCode;

/// The stock `engine` binary: the shared CLI over the engine's built-in
/// registry only. A game binary is the same one line with its own `Game`
/// (see `engine_cli::cli` and ADR-0029).
fn main() -> ExitCode {
    engine_cli::cli::main(&engine_cli::Game::engine())
}
