//! `campsite [--max-ticks N]` plays the game in a window.
//! `campsite render --to out.png` renders one frame headless (1280×720).
//! `campsite run|test|inspect|replay|mix|import|package` are the `engine`
//! subcommands, and `campsite mcp` serves the MCP tools over stdio, all
//! with this game's registry (see AGENTS.md and ADR-0029).

use std::process::ExitCode;

fn main() -> ExitCode {
    engine_cli::cli::main(&campsite::game())
}
