use std::process::ExitCode;

/// The stock `engine-mcp` binary: the shared MCP server over the engine's
/// built-in registry only. A game binary serves its own registry with
/// `Game::with_mcp(engine_mcp::serve_stdio)` (see ADR-0029).
fn main() -> ExitCode {
    engine_mcp::serve_stdio(&engine_cli::Game::engine())
}
