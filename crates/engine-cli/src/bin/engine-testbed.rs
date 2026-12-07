//! The shared CLI over `engine_cli::testbed`'s registries, for the
//! engine's own tests. Not something to build a scene against.

fn main() -> std::process::ExitCode {
    engine_cli::cli::main(&engine_cli::testbed::game())
}
