//! A thin `rmcp`-based MCP server exposing the seven `engine` CLI commands
//! (`run`/`test`/`inspect`/`replay`/`render`/`mix`/`import`) as typed tools —
//! see ADR-0007 for why every tool body here is just arg-shaping around
//! `engine_cli`'s public core functions, never a second implementation of
//! any command's logic.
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
use engine_cli::recording::Recording;
use engine_cli::{Game, SimSource};
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::tool::ToolCallContext;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ServerCapabilities, ServerInfo,
};
use rmcp::service::RequestContext;
use rmcp::ServiceExt;
use rmcp::{schemars, tool, tool_handler, tool_router, ErrorData, RoleServer, ServerHandler};
use serde::Deserialize;
use serde_json::json;
use std::process::ExitCode;

fn ok(value: serde_json::Value) -> CallToolResult {
    CallToolResult::structured(value)
}

fn err(e: CliError) -> CallToolResult {
    CallToolResult::structured_error(json!({ "error": e }))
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

/// Resolves a `scenario`/`scene` pair the way `test`/`inspect`'s CLI clap
/// groups do: at most one may be given, and if neither is, `"basic"` is the
/// default scenario — mirrors `main.rs`'s inline handling for those two
/// commands (there's no clap here to enforce it structurally, so the check
/// is explicit).
fn sim_source(
    game: &Game,
    scenario: Option<String>,
    scene: Option<String>,
) -> Result<SimSource, CliError> {
    match (scenario, scene) {
        (Some(_), Some(_)) => Err(CliError::new(
            "SIM_SOURCE_CONFLICT",
            "specify at most one of `scenario` or `scene`",
        )),
        (_, Some(scene)) => Ok(SimSource::Scene(scene.into())),
        (Some(scenario), None) => Ok(SimSource::Scenario(scenario)),
        (None, None) => Ok(game.default_source()),
    }
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct RunParams {
    /// Path to the scene file to load and run.
    pub scene: String,
    /// Seed for the deterministic RNG. Defaults to 1.
    pub seed: Option<u64>,
    /// Number of ticks to run. Defaults to 60.
    pub ticks: Option<u64>,
    /// Content-addressed asset store directory. Defaults to "assets" — only
    /// matters if the scene uses `Animator`/asset-referencing components.
    pub assets_dir: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct TestParams {
    /// Name of a built-in scenario (e.g. "basic"). Conflicts with `scene`;
    /// defaults to "basic" if neither is given.
    pub scenario: Option<String>,
    /// Path to a scene file. Conflicts with `scenario`.
    pub scene: Option<String>,
    pub seed: Option<u64>,
    pub ticks: Option<u64>,
    /// Content-addressed asset store directory. Defaults to "assets".
    pub assets_dir: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct InspectParams {
    /// Name of a built-in scenario. Defaults to "basic" if none of
    /// `scenario`/`scene`/`recording` is given.
    pub scenario: Option<String>,
    /// Path to a scene file. Conflicts with `scenario` and `recording`.
    pub scene: Option<String>,
    /// Path to a recording file. Conflicts with `scenario` and `scene`.
    pub recording: Option<String>,
    pub seed: Option<u64>,
    pub ticks: Option<u64>,
    /// Content-addressed asset store directory. Defaults to "assets".
    pub assets_dir: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ReplayParams {
    /// Path to the recording file to replay.
    pub recording: String,
    /// Content-addressed asset store directory. Defaults to "assets".
    pub assets_dir: Option<String>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct RenderParams {
    /// Path to the scene file to load, run, and render.
    pub scene: String,
    /// Path to write the rendered PNG to.
    pub to: String,
    /// Content-addressed asset store directory. Defaults to "assets".
    pub assets_dir: Option<String>,
    pub seed: Option<u64>,
    pub ticks: Option<u64>,
    /// Output image width in pixels. Defaults to 256.
    pub width: Option<u32>,
    /// Output image height in pixels. Defaults to 256.
    pub height: Option<u32>,
    /// Frames of the final world to render on one context, the image being
    /// the last; `stats.timing` reports their median CPU and GPU times
    /// (the first frame, which uploads every asset, apart). Defaults to 1.
    pub frames: Option<u32>,
    /// Time each frame as if the camera had moved: every view culled and
    /// every shadow view drawn again. Defaults to false.
    pub moving: Option<bool>,
    /// Time each pass on the GPU with timestamp queries
    /// (`stats.timing.gpu_ms`). Defaults to true; false leaves every GPU
    /// value null.
    pub gpu_times: Option<bool>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct MixParams {
    /// Path to the scene file to load, run, and mix down to a WAV file.
    pub scene: String,
    /// Path to write the mixed-down WAV file to.
    pub to: String,
    /// Content-addressed asset store directory. Defaults to "assets".
    pub assets_dir: Option<String>,
    pub seed: Option<u64>,
    pub ticks: Option<u64>,
    /// Output sample rate in Hz. Defaults to 44100.
    pub sample_rate: Option<u32>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
pub struct ImportParams {
    /// Path to a glTF file (.gltf/.glb), a loose image file, an HDR
    /// environment map (.hdr/.exr), a font (.ttf/.otf), or an audio file
    /// (.wav/.ogg) to import.
    pub input: String,
    /// Content-addressed asset store directory. Defaults to "assets".
    pub assets_dir: Option<String>,
    /// glTF only: emit one `[prefab.<name>]` with a part per glTF part
    /// (each named after its node) instead of one `[[entity]]` each. The
    /// meshes and hashes are the default import's.
    pub prefab: Option<String>,
    /// glTF only: emit a kit, one `[prefab.<node>]` per glTF mesh node,
    /// each mesh in its node's own space (a module at its own origin), its
    /// primitives as parts named after their materials. Not with `prefab`.
    pub kit: Option<bool>,
    /// glTF only: generate levels of detail for every unskinned part
    /// (ADR-0068), and an impostor for each group of 20,000 triangles or
    /// more (ADR-0069), written into each part's `MeshRef.lod` and listed
    /// in `parts[].lod`.
    pub lod: Option<bool>,
    /// Import a grayscale image (a 16-bit PNG, say) as a terrain's
    /// heightmap (ADR-0070), not a texture: `heightmap_hash` and
    /// `heightmap_samples` in the response, and a `Terrain` entity as the
    /// fragment. Alone, not with the glTF options.
    pub heightmap: Option<bool>,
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

    /// A tool call's `assets_dir`, or the game's default when omitted.
    fn assets_dir(&self, given: Option<String>) -> std::path::PathBuf {
        given
            .map(Into::into)
            .unwrap_or_else(|| self.game.assets_dir.clone())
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

/// Each tool's body, run off the async workers by `WeftServer::blocking`.
impl WeftServer {
    fn run_now(&self, p: RunParams) -> CallToolResult {
        let seed = p.seed.unwrap_or(1);
        let ticks = p.ticks.unwrap_or(60);
        if ticks == 0 {
            return err(CliError::invalid_ticks(ticks));
        }
        let assets_dir = self.assets_dir(p.assets_dir);
        match self.game.run_and_dump(
            SimSource::Scene(p.scene.clone().into()),
            seed,
            ticks,
            &assets_dir,
        ) {
            Ok(world) => ok(json!({
                "status": "ok",
                "scene": p.scene,
                "seed": seed,
                "ticks": ticks,
                "world": world,
            })),
            Err(e) => err(e),
        }
    }

    fn test_now(&self, p: TestParams) -> CallToolResult {
        let seed = p.seed.unwrap_or(1);
        let ticks = p.ticks.unwrap_or(60);
        if ticks == 0 {
            return err(CliError::invalid_ticks(ticks));
        }
        let source = match sim_source(&self.game, p.scenario, p.scene) {
            Ok(source) => source,
            Err(e) => return err(e),
        };
        let label = source.label();
        let assets_dir = self.assets_dir(p.assets_dir);
        match self
            .game
            .verify_determinism(source, seed, ticks, &assets_dir)
        {
            Ok(json) => ok(json!({
                "status": "pass",
                "source": label,
                "seed": seed,
                "ticks": ticks,
                "world": json,
            })),
            Err(engine_cli::DeterminismResult::Error(e)) => err(e),
            Err(engine_cli::DeterminismResult::Mismatch(fail)) => ok(json!({
                "status": "fail",
                "source": fail.source,
                "reason": "nondeterministic",
                "run_a": fail.json_a,
                "run_b": fail.json_b,
            })),
        }
    }

    fn inspect_now(&self, p: InspectParams) -> CallToolResult {
        if p.recording.is_some() && (p.scenario.is_some() || p.scene.is_some()) {
            return err(CliError::new(
                "SIM_SOURCE_CONFLICT",
                "specify at most one of `scenario`, `scene` or `recording`",
            ));
        }
        let (source, seed, ticks) = if let Some(path) = p.recording {
            match Recording::load(path.as_ref()) {
                Ok(r) => {
                    let seed = r.seed;
                    let ticks = r.ticks;
                    (r.source(), seed, ticks)
                }
                Err(e) => return err(e),
            }
        } else {
            let seed = p.seed.unwrap_or(1);
            let ticks = p.ticks.unwrap_or(60);
            let source = match sim_source(&self.game, p.scenario, p.scene) {
                Ok(source) => source,
                Err(e) => return err(e),
            };
            (source, seed, ticks)
        };

        if ticks == 0 {
            return err(CliError::invalid_ticks(ticks));
        }

        let assets_dir = self.assets_dir(p.assets_dir);
        match self.game.run_and_dump(source, seed, ticks, &assets_dir) {
            Ok(world) => ok(world),
            Err(e) => err(e),
        }
    }

    fn replay_now(&self, p: ReplayParams) -> CallToolResult {
        let recording = match Recording::load(p.recording.as_ref()) {
            Ok(r) => r,
            Err(e) => return err(e),
        };
        if recording.ticks == 0 {
            return err(CliError::invalid_ticks(recording.ticks));
        }

        let assets_dir = self.assets_dir(p.assets_dir);
        let source = recording.source();
        let result = match recording.dump_every {
            Some(every) if every > 0 => self
                .game
                .run_and_dump_snapshots(source, recording.seed, recording.ticks, every, &assets_dir)
                .map(|snapshots| json!({ "snapshots": snapshots })),
            _ => self
                .game
                .run_and_dump(source, recording.seed, recording.ticks, &assets_dir)
                .map(|world| json!({ "world": world })),
        };

        match result {
            Ok(json) => ok(json),
            Err(e) => err(e),
        }
    }

    fn render_now(&self, p: RenderParams) -> CallToolResult {
        let seed = p.seed.unwrap_or(1);
        let ticks = p.ticks.unwrap_or(60);
        if ticks == 0 {
            return err(CliError::invalid_ticks(ticks));
        }
        let assets_dir = self.assets_dir(p.assets_dir);
        let (default_width, default_height) = self.game.render_size();
        let width = p.width.unwrap_or(default_width);
        let height = p.height.unwrap_or(default_height);

        let repeat = engine_cli::FrameRepeat {
            frames: p.frames.unwrap_or(1),
            moving: p.moving.unwrap_or(false),
            gpu: p.gpu_times.unwrap_or(true),
        };
        match self.game.render_scene_timed(
            p.scene.as_ref(),
            seed,
            ticks,
            (width, height),
            &assets_dir,
            p.to.as_ref(),
            repeat,
        ) {
            Ok(stats) => ok(json!({
                "status": "ok",
                "scene": p.scene,
                "to": p.to,
                "width": width,
                "height": height,
                "stats": stats,
            })),
            Err(e) => err(e),
        }
    }

    fn mix_now(&self, p: MixParams) -> CallToolResult {
        let seed = p.seed.unwrap_or(1);
        let ticks = p.ticks.unwrap_or(60);
        if ticks == 0 {
            return err(CliError::invalid_ticks(ticks));
        }
        let assets_dir = self.assets_dir(p.assets_dir);
        let sample_rate = p.sample_rate.unwrap_or(44100);

        match self.game.mix_scene(
            p.scene.as_ref(),
            seed,
            ticks,
            sample_rate,
            &assets_dir,
            p.to.as_ref(),
        ) {
            Ok(()) => ok(json!({
                "status": "ok",
                "scene": p.scene,
                "to": p.to,
                "sample_rate": sample_rate,
                "ticks": ticks,
            })),
            Err(e) => err(e),
        }
    }

    fn import_now(&self, p: ImportParams) -> CallToolResult {
        let assets_dir = self.assets_dir(p.assets_dir);
        let options = engine_cli::ImportOptions {
            prefab: p.prefab,
            kit: p.kit.unwrap_or(false),
            lod: p.lod.unwrap_or(false),
            heightmap: p.heightmap.unwrap_or(false),
        };
        match engine_cli::import_asset_with(p.input.as_ref(), &assets_dir, &options) {
            Ok(result) => ok(result.to_json(p.input.as_ref(), &assets_dir)),
            Err(e) => err(e),
        }
    }
}

#[tool_router]
impl WeftServer {
    /// Loads a scene file, runs it for `ticks` ticks, and returns the final
    /// world state — the same operation as `engine run`.
    #[tool(
        name = "weft_run",
        description = "Load a scene file, run it for N ticks, and return the final world state."
    )]
    async fn run(&self, Parameters(p): Parameters<RunParams>) -> CallToolResult {
        self.blocking(move |server| server.run_now(p)).await
    }

    /// Runs a scenario or scene twice and verifies it produces byte-identical
    /// world state — the same operation as `engine test`.
    #[tool(
        name = "weft_test",
        description = "Run a scenario or scene twice and verify it is deterministic."
    )]
    async fn test(&self, Parameters(p): Parameters<TestParams>) -> CallToolResult {
        self.blocking(move |server| server.test_now(p)).await
    }

    /// Dumps a scenario's, scene's, or recording's final world state as
    /// JSON — the same operation as `engine inspect`.
    #[tool(
        name = "weft_inspect",
        description = "Dump a scenario's, scene's, or recording's final world state as JSON."
    )]
    async fn inspect(&self, Parameters(p): Parameters<InspectParams>) -> CallToolResult {
        self.blocking(move |server| server.inspect_now(p)).await
    }

    /// Replays a recording file deterministically — the same operation as
    /// `engine replay`.
    #[tool(
        name = "weft_replay",
        description = "Replay a recording file deterministically."
    )]
    async fn replay(&self, Parameters(p): Parameters<ReplayParams>) -> CallToolResult {
        self.blocking(move |server| server.replay_now(p)).await
    }

    /// Loads a scene file, runs it, and renders the final world state to a
    /// PNG file — the same operation as `engine render`.
    #[tool(
        name = "weft_render",
        description = "Load a scene file, run it, and render the final world state to a PNG file. Reports what the frame drew and how long it took (stats.timing: CPU ms per step, GPU ms per pass); frames > 1 renders that many and reports medians."
    )]
    async fn render(&self, Parameters(p): Parameters<RenderParams>) -> CallToolResult {
        self.blocking(move |server| server.render_now(p)).await
    }

    /// Loads a scene file, runs it, and writes the resulting audio mixdown
    /// to a WAV file — the same operation as `engine mix`. No real audio
    /// device is used or required (see ADR-0016).
    #[tool(
        name = "weft_mix",
        description = "Load a scene file, run it, and write the resulting audio mixdown to a WAV file. No real audio device required."
    )]
    async fn mix(&self, Parameters(p): Parameters<MixParams>) -> CallToolResult {
        self.blocking(move |server| server.mix_now(p)).await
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
        description = "Import a glTF, image, HDR environment map (.hdr/.exr), font (.ttf/.otf), or audio (.wav/.ogg) file into the asset store and return a pasteable scene-text-file fragment, the hashes, and (glTF) each part by name with its mesh bounds. A glTF's parts are named after their nodes; `prefab` wraps them in one prefab, `kit` emits one prefab per node at its own origin, `lod` generates levels of detail and impostors. `heightmap` imports a grayscale image as a terrain's heights."
    )]
    async fn import(&self, Parameters(p): Parameters<ImportParams>) -> CallToolResult {
        self.blocking(move |server| server.import_now(p)).await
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
        if let Some(scene) = &self.game.default_scene {
            instructions.push_str(&format!(
                " Default scene (used by weft_test/weft_inspect when no scenario or scene \
                 is given): '{}'.",
                scene.display()
            ));
        }
        ServerInfo::new(ServerCapabilities::builder().enable_tools().build())
            .with_instructions(instructions)
    }
}
