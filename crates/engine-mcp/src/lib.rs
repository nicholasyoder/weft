//! A thin `rmcp`-based MCP server exposing the seven `engine` CLI commands
//! (`run`/`test`/`inspect`/`replay`/`render`/`mix`/`import`) as typed tools.
//! Each tool is one line (ADR-0007, ADR-0081): its arguments deserialize
//! straight into the operation's request (`engine_cli::RunRequest`, ...,
//! which is also the tool's parameter schema), the `Game` operation applies
//! the defaults, checks them and builds the JSON, and the tool returns that
//! JSON as it is. Nothing here is a second implementation of any
//! operation, its checks or its output.
//!
//! Every tool returns a *tool-level* result (`CallToolResult::structured`
//! on success, `CallToolResult::structured_error` on failure), never an
//! MCP-protocol-level `ErrorData` — a domain failure like "unknown
//! scenario" is something the calling agent should see and reason about,
//! not have hidden behind an opaque protocol error (see the doc comment on
//! `rmcp::model::CallToolResult::error` for the distinction this follows).
//! The error payload is always `{"error": {code, message, context}}`, the
//! exact `Serialize` shape of `engine_cli::diagnostics::CliError` — the
//! same envelope `engine`'s own `--format json` mode prints to stderr, so
//! the diagnostics contract is identical on both surfaces.
//!
//! That envelope covers every error a tool body can produce, but not one
//! `rmcp` produces itself: a call whose arguments don't match the tool's
//! declared JSON schema (a missing required field, a wrong type) is rejected
//! by `rmcp`'s own `Parameters<T>` extractor before a tool body ever runs,
//! as a plain-text `CallToolResult::error(...)` with no `structured_content`
//! (see `into_tool_argument_error` in `rmcp::handler::server::router::tool`).
//! `WeftServer::call_tool` below intercepts exactly that shape — `is_error`
//! but no `structured_content`, which no tool body here ever produces on its
//! own — and re-wraps it as a `CliError::invalid_params` so the envelope
//! really is uniform across every failure, not just the ones tool bodies
//! produce.

use engine_cli::diagnostics::{catch_panic, CliError};
use engine_cli::{
    Game, ImportRequest, InspectRequest, MixRequest, RenderRequest, ReplayRequest, Response,
    RunRequest, TestRequest,
};
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::tool::ToolCallContext;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ServerCapabilities, ServerInfo,
};
use rmcp::service::RequestContext;
use rmcp::ServiceExt;
use rmcp::{tool, tool_handler, tool_router, ErrorData, RoleServer, ServerHandler};
use serde_json::json;
use std::process::ExitCode;

fn ok(value: serde_json::Value) -> CallToolResult {
    CallToolResult::structured(value)
}

fn err(e: CliError) -> CallToolResult {
    CallToolResult::structured_error(json!({ "error": e }))
}

/// An operation's outcome as a tool result: its response's JSON, or the
/// error envelope. A `test` that found nondeterminism is a response, so a
/// success.
fn reply<R: Response>(result: Result<R, CliError>) -> CallToolResult {
    match result {
        Ok(response) => ok(response.into_json()),
        Err(e) => err(e),
    }
}

/// Detects and re-wraps `rmcp`'s pre-tool-body schema-rejection shape (see
/// the module doc comment): `is_error` with no `structured_content` is a
/// combination no tool body in this crate ever produces on its own — every
/// domain error here goes through `err()` above, which always sets
/// `structured_content`. Anything else passes through untouched.
fn rewrap_schema_rejection(result: CallToolResult) -> CallToolResult {
    if result.is_error != Some(true) || result.structured_content.is_some() {
        return result;
    }
    let message = result
        .content
        .first()
        .and_then(|c| c.as_text())
        .map(|t| t.text.clone())
        .unwrap_or_else(|| "invalid tool arguments".to_string());
    err(CliError::invalid_params(message))
}

/// The MCP server for one [`Game`]: every tool runs against that game's
/// component/system registry and defaults (see ADR-0029). The stock
/// `engine-mcp` binary is `WeftServer::new()` (the engine-only registry); a
/// game binary serves `WeftServer::for_game(its_game)` — most simply via
/// [`serve_stdio`] as its `Game::with_mcp` hook.
#[derive(Debug, Clone)]
pub struct WeftServer {
    game: Game,
    tool_router: ToolRouter<Self>,
}

impl Default for WeftServer {
    fn default() -> Self {
        Self::new()
    }
}

impl WeftServer {
    /// A server over the engine's built-in registry only.
    pub fn new() -> Self {
        Self::for_game(Game::engine())
    }

    /// A server over `game`'s registries and defaults.
    pub fn for_game(game: Game) -> Self {
        Self {
            game,
            tool_router: Self::tool_router(),
        }
    }

    /// Runs a tool's body on a blocking thread (an import's bake takes
    /// seconds), so the server keeps answering, and turns a panic into an
    /// `INTERNAL_PANIC` result rather than no reply.
    async fn blocking(
        &self,
        body: impl FnOnce(&Self) -> CallToolResult + Send + 'static,
    ) -> CallToolResult {
        let server = self.clone();
        match tokio::task::spawn_blocking(move || catch_panic(|| body(&server))).await {
            Ok(result) => result.unwrap_or_else(err),
            Err(e) => err(CliError::internal_panic(&e.to_string(), None)),
        }
    }
}

/// Serves `game`'s MCP tools over stdio until the client disconnects —
/// both the stock `engine-mcp` binary's whole `main` and the shape
/// `Game::with_mcp` wants, so a game binary gets a `<game> mcp` subcommand
/// with `Game::new(...).with_mcp(engine_mcp::serve_stdio)`.
pub fn serve_stdio(game: &Game) -> ExitCode {
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => {
            CliError::new("MCP_SERVER_ERROR", format!("failed to start runtime: {e}")).print(false);
            return ExitCode::FAILURE;
        }
    };
    let server = WeftServer::for_game(game.clone());
    let result: Result<(), Box<dyn std::error::Error>> = runtime.block_on(async move {
        let service = server.serve(rmcp::transport::stdio()).await?;
        service.waiting().await?;
        Ok(())
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            CliError::new("MCP_SERVER_ERROR", e.to_string()).print(false);
            ExitCode::FAILURE
        }
    }
}

#[tool_router]
impl WeftServer {
    /// Loads a scene file, runs it for `ticks` ticks, and returns the final
    /// world state — the same operation as `engine run`.
    #[tool(
        name = "weft_run",
        description = "Load a scene file (or a recording: a scene, seed, ticks and each tick's held keys, mouse motion and scroll), run it for N ticks, and return the final world state."
    )]
    async fn run(&self, Parameters(r): Parameters<RunRequest>) -> CallToolResult {
        self.blocking(move |s| reply(s.game.run_op(r))).await
    }

    /// Runs a scenario or scene twice and verifies it produces byte-identical
    /// world state — the same operation as `engine test`.
    #[tool(
        name = "weft_test",
        description = "Run a scenario, scene or recording (with its input) twice and verify it is deterministic."
    )]
    async fn test(&self, Parameters(r): Parameters<TestRequest>) -> CallToolResult {
        self.blocking(move |s| reply(s.game.test_op(r))).await
    }

    /// Dumps a scenario's, scene's, or recording's final world state as
    /// JSON — the same operation as `engine inspect`.
    #[tool(
        name = "weft_inspect",
        description = "Dump a scenario's, scene's, or recording's final world state as JSON."
    )]
    async fn inspect(&self, Parameters(r): Parameters<InspectRequest>) -> CallToolResult {
        self.blocking(move |s| reply(s.game.inspect_op(r))).await
    }

    /// Replays a recording file deterministically — the same operation as
    /// `engine replay`.
    #[tool(
        name = "weft_replay",
        description = "Replay a recording file deterministically."
    )]
    async fn replay(&self, Parameters(r): Parameters<ReplayRequest>) -> CallToolResult {
        self.blocking(move |s| reply(s.game.replay_op(r))).await
    }

    /// Loads a scene file, runs it, and renders the final world state to a
    /// PNG file — the same operation as `engine render`.
    #[tool(
        name = "weft_render",
        description = "Load a scene file (or a recording, whose input drives it: a frame of a walk), run it, and render the final world state to a PNG file. `every` (ticks between frames) and `from` draw the run instead, as numbered PNGs, or as a video when `to` is an .mp4 (needs ffmpeg). Optional `camera` selects a named Camera entity or renders from an explicit viewpoint (world space or relative to an entity). Reports what the frame drew and how long it took (stats.timing: CPU ms per step, GPU ms per pass); frames > 1 renders that many and reports medians."
    )]
    async fn render(&self, Parameters(r): Parameters<RenderRequest>) -> CallToolResult {
        self.blocking(move |s| reply(s.game.render_op(r))).await
    }

    /// Loads a scene file, runs it, and writes the resulting audio mixdown
    /// to a WAV file — the same operation as `engine mix`. No real audio
    /// device is used or required (see ADR-0016).
    #[tool(
        name = "weft_mix",
        description = "Load a scene file (or a recording), run it, and write the resulting audio mixdown to a WAV file. No real audio device required."
    )]
    async fn mix(&self, Parameters(r): Parameters<MixRequest>) -> CallToolResult {
        self.blocking(move |s| reply(s.game.mix_op(r))).await
    }

    /// Converts a glTF file, a loose image file, a font file, or an audio
    /// file into the content-addressed asset store and returns a
    /// pasteable scene-text-file fragment — the same operation as
    /// `engine import`.
    /// Unlike the CLI's optional `--out`, this always returns the fragment
    /// as tool output rather than writing a file (an agent driving this
    /// tool already has filesystem tools of its own if it wants one
    /// written out).
    #[tool(
        name = "weft_import",
        description = "Import a glTF, image, HDR environment map (.hdr/.exr), font (.ttf/.otf), or audio (.wav/.ogg) file into the asset store and return a pasteable scene-text-file fragment, the hashes, and (glTF) each part by name with its mesh bounds. A glTF's parts are named after their nodes; `prefab` wraps them in one prefab, `kit` emits one prefab per node at its own origin, `lod` generates levels of detail and impostors. `like` names an earlier import's store, whose skeleton and clips are kept where the same. `max_texture_size` caps a texture's longest side, and `compress_textures` stores textures as BC7 (`texture_use` says what a loose image holds). `heightmap` imports a grayscale image as a terrain's heights."
    )]
    async fn import(&self, Parameters(r): Parameters<ImportRequest>) -> CallToolResult {
        self.blocking(move |s| reply(s.game.import_op(r))).await
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for WeftServer {
    /// Hand-written (rather than macro-generated) so the response can be
    /// inspected on the way out — see the module doc comment for why.
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ErrorData> {
        let tcc = ToolCallContext::new(self, request, context);
        let response = self.tool_router.call(tcc).await?;
        Ok(match response {
            CallToolResponse::Complete(result) => {
                CallToolResponse::Complete(rewrap_schema_rejection(result))
            }
            other => other,
        })
    }

    fn get_info(&self) -> ServerInfo {
        let name = self.game.name;
        let mut instructions = format!(
            "Weft MCP server for '{name}'. Seven tools (weft_run, weft_test, weft_inspect, \
             weft_replay, weft_render, weft_mix, weft_import) are 1:1 wrappers over the \
             `{name}` CLI's run/test/inspect/replay/render/mix/import subcommands, with \
             identical semantics and error shape, loading scenes against '{name}''s own \
             component/system registry. Every failure returns a structured \
             {{\"error\": {{\"code\", \"message\", \"context\"}}}} payload — see AGENTS.md \
             at the repo root for the full contract. Default assets_dir: '{}'.",
            self.game.assets_dir.display()
        );
        if self.game.detail != engine_cli::Detail::default() {
            instructions.push_str(&format!(
                " Default detail (weft_render's `detail` when none is given): {}.",
                self.game.detail
            ));
        }
        if let Some(scene) = &self.game.default_scene {
            instructions.push_str(&format!(
                " Default scene (used by weft_run/weft_render/weft_mix when no scene is \
                 given, and by weft_test/weft_inspect when no scenario or scene is): '{}'.",
                scene.display()
            ));
        }
        ServerInfo::new(ServerCapabilities::builder().enable_tools().build())
            .with_instructions(instructions)
    }
}
