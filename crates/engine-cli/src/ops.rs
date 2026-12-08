//! The operations (ADR-0007, ADR-0029, ADR-0081): one `Game` method per
//! operation, the one implementation the CLI's `commands`, `engine-mcp`'s
//! tools and Rust callers share.
//!
//! The seven the CLI and MCP both offer take a request and give a response:
//! [`Game::run_op`] takes a [`RunRequest`] and so on. A request holds what
//! a caller gave, every optional argument `None` when omitted, and the
//! operation applies the defaults (the engine's, or the game's: its default
//! scene, assets dir and render size), checks the arguments, and builds the
//! JSON both surfaces answer with ([`Response::into_json`]). The CLI only
//! parses arguments into a request and formats the response; an MCP tool
//! deserializes its arguments straight into the request (each request is
//! the tool's parameter schema) and returns the JSON as it is.
//!
//! Below them are the building blocks those operations run on
//! ([`Game::run_and_dump`], [`Game::render_scene_timed`], ...), which Rust
//! callers use directly. They take every argument explicitly and apply no
//! defaults. A tick count of 0 is a request rule (`INVALID_TICKS`), not a
//! building-block one: `run_and_dump` with 0 ticks dumps the loaded world
//! as it is before the first tick, which `package` and tests rely on.

use std::path::{Path, PathBuf};

use engine_core::sim::Sim;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::diagnostics::{self, CliError};
use crate::import::{import_asset_with, ImportOptions, ImportResult};
use crate::recording::Recording;
use crate::sim::{step_and_dispatch, Built, SimSource};
use crate::{live, Game, DEFAULT_ASSETS_DIR};

/// `seed` when a request gives none.
pub const DEFAULT_SEED: u64 = 1;
/// `ticks` when a request gives none.
pub const DEFAULT_TICKS: u64 = 60;
/// `mix`'s `sample_rate` when a request gives none.
pub const DEFAULT_SAMPLE_RATE: u32 = 44_100;
/// `render`'s `frames` when a request gives none.
pub const DEFAULT_FRAMES: u32 = 1;

/// What an operation answers with.
pub trait Response {
    /// The JSON both surfaces answer with: what `--format json` prints on
    /// stdout, and an MCP tool's `structuredContent`.
    fn into_json(self) -> Value;

    /// Whether the operation passed. Only `test` can fail without an error:
    /// nondeterminism is an answer (on stdout, and an MCP success), but the
    /// CLI exits non-zero for it.
    fn passed(&self) -> bool {
        true
    }
}

/// `run`: a scene file run for `ticks` ticks.
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
pub struct RunRequest {
    /// Path to the scene file to load and run. Optional when the game has
    /// a default scene, which is then used.
    pub scene: Option<PathBuf>,
    /// Seed for the deterministic RNG. Defaults to 1.
    pub seed: Option<u64>,
    /// Number of ticks to run, at least 1. Defaults to 60.
    pub ticks: Option<u64>,
    /// Content-addressed asset store directory. Defaults to the game's
    /// ("assets" for the engine).
    pub assets_dir: Option<PathBuf>,
}

/// `test`: a scenario or scene run twice, its two world dumps compared.
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
pub struct TestRequest {
    /// Name of a built-in scenario (e.g. "basic"). Conflicts with `scene`;
    /// with neither, the game's default scene, else "basic".
    pub scenario: Option<String>,
    /// Path to a scene file. Conflicts with `scenario`.
    pub scene: Option<PathBuf>,
    /// Seed for the deterministic RNG. Defaults to 1.
    pub seed: Option<u64>,
    /// Number of ticks to run, at least 1. Defaults to 60.
    pub ticks: Option<u64>,
    /// Content-addressed asset store directory. Defaults to the game's
    /// ("assets" for the engine).
    pub assets_dir: Option<PathBuf>,
}

/// `inspect`: a scenario's, scene's or recording's final world dump.
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
pub struct InspectRequest {
    /// Name of a built-in scenario. With none of `scenario`/`scene`/
    /// `recording`, the game's default scene, else "basic".
    pub scenario: Option<String>,
    /// Path to a scene file. Conflicts with `scenario` and `recording`.
    pub scene: Option<PathBuf>,
    /// Path to a recording file, whose own seed and ticks are used.
    /// Conflicts with `scenario` and `scene`.
    pub recording: Option<PathBuf>,
    /// Seed for the deterministic RNG. Defaults to 1.
    pub seed: Option<u64>,
    /// Number of ticks to run, at least 1. Defaults to 60.
    pub ticks: Option<u64>,
    /// Content-addressed asset store directory. Defaults to the game's
    /// ("assets" for the engine).
    pub assets_dir: Option<PathBuf>,
}

/// `replay`: a recording file run as it says.
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
pub struct ReplayRequest {
    /// Path to the recording file to replay.
    pub recording: PathBuf,
    /// Content-addressed asset store directory. Defaults to the game's
    /// ("assets" for the engine).
    pub assets_dir: Option<PathBuf>,
}

/// `render`: a scene file run, then its final world drawn to a PNG.
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
pub struct RenderRequest {
    /// Path to the scene file to load, run, and render. Optional when the
    /// game has a default scene, which is then used.
    pub scene: Option<PathBuf>,
    /// Path to write the rendered PNG to.
    pub to: PathBuf,
    /// Content-addressed asset store directory. Defaults to the game's
    /// ("assets" for the engine).
    pub assets_dir: Option<PathBuf>,
    /// Seed for the deterministic RNG. Defaults to 1.
    pub seed: Option<u64>,
    /// Number of ticks to run, at least 1. Defaults to 60.
    pub ticks: Option<u64>,
    /// Output image width in pixels. Defaults to the game's (256 for the
    /// engine).
    pub width: Option<u32>,
    /// Output image height in pixels. Defaults to the game's (256 for the
    /// engine).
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

/// `mix`: a scene file run, its audio mixed down to a WAV file.
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
pub struct MixRequest {
    /// Path to the scene file to load, run, and mix down to a WAV file.
    /// Optional when the game has a default scene, which is then used.
    pub scene: Option<PathBuf>,
    /// Path to write the mixed-down WAV file to.
    pub to: PathBuf,
    /// Content-addressed asset store directory. Defaults to the game's
    /// ("assets" for the engine).
    pub assets_dir: Option<PathBuf>,
    /// Seed for the deterministic RNG. Defaults to 1.
    pub seed: Option<u64>,
    /// Number of ticks to run, at least 1. Defaults to 60.
    pub ticks: Option<u64>,
    /// Output sample rate in Hz, 8000 to 192000. Defaults to 44100.
    pub sample_rate: Option<u32>,
}

/// `import`: a file into the asset store, with a scene fragment for it.
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
pub struct ImportRequest {
    /// Path to a glTF file (.gltf/.glb), a loose image file, an HDR
    /// environment map (.hdr/.exr), a font (.ttf/.otf), or an audio file
    /// (.wav/.ogg) to import.
    pub input: PathBuf,
    /// Content-addressed asset store directory. Defaults to the game's
    /// ("assets" for the engine).
    pub assets_dir: Option<PathBuf>,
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

/// What `run` answers: `{status: "ok", scene, seed, ticks, world}`.
#[derive(Debug, Clone)]
pub struct RunResponse {
    pub scene: PathBuf,
    pub seed: u64,
    pub ticks: u64,
    pub world: Value,
}

impl Response for RunResponse {
    fn into_json(self) -> Value {
        json!({
            "status": "ok",
            "scene": self.scene.display().to_string(),
            "seed": self.seed,
            "ticks": self.ticks,
            "world": self.world,
        })
    }
}

/// What `test` answers: a pass with the world dump, or the two dumps that
/// differed.
#[derive(Debug, Clone)]
pub enum TestResponse {
    /// `{status: "pass", source, seed, ticks, world}`.
    Pass {
        source: String,
        seed: u64,
        ticks: u64,
        world: Value,
    },
    /// `{status: "fail", source, reason: "nondeterministic", run_a, run_b}`.
    Fail(DeterminismFailure),
}

impl Response for TestResponse {
    fn into_json(self) -> Value {
        match self {
            TestResponse::Pass {
                source,
                seed,
                ticks,
                world,
            } => json!({
                "status": "pass",
                "source": source,
                "seed": seed,
                "ticks": ticks,
                "world": world,
            }),
            TestResponse::Fail(fail) => json!({
                "status": "fail",
                "source": fail.source,
                "reason": "nondeterministic",
                "run_a": fail.json_a,
                "run_b": fail.json_b,
            }),
        }
    }

    fn passed(&self) -> bool {
        matches!(self, TestResponse::Pass { .. })
    }
}

/// What `inspect` answers: the world dump itself, with no wrapper.
#[derive(Debug, Clone)]
pub struct InspectResponse {
    pub world: Value,
}

impl Response for InspectResponse {
    fn into_json(self) -> Value {
        self.world
    }
}

/// What `replay` answers: `{world}`, or `{snapshots}` for a recording with
/// `dump_every`.
#[derive(Debug, Clone)]
pub enum ReplayResponse {
    World(Value),
    Snapshots(Vec<Value>),
}

impl Response for ReplayResponse {
    fn into_json(self) -> Value {
        match self {
            ReplayResponse::World(world) => json!({ "world": world }),
            ReplayResponse::Snapshots(snapshots) => json!({ "snapshots": snapshots }),
        }
    }
}

/// What `render` answers: `{status: "ok", scene, to, width, height,
/// stats}`, `stats` being what the frame drew and how long it took.
#[derive(Debug, Clone)]
pub struct RenderResponse {
    pub scene: PathBuf,
    pub to: PathBuf,
    pub width: u32,
    pub height: u32,
    pub report: engine_render::RenderReport,
}

impl Response for RenderResponse {
    fn into_json(self) -> Value {
        json!({
            "status": "ok",
            "scene": self.scene.display().to_string(),
            "to": self.to.display().to_string(),
            "width": self.width,
            "height": self.height,
            "stats": self.report,
        })
    }
}

/// What `mix` answers: `{status: "ok", scene, to, sample_rate, ticks}`.
#[derive(Debug, Clone)]
pub struct MixResponse {
    pub scene: PathBuf,
    pub to: PathBuf,
    pub sample_rate: u32,
    pub ticks: u64,
}

impl Response for MixResponse {
    fn into_json(self) -> Value {
        json!({
            "status": "ok",
            "scene": self.scene.display().to_string(),
            "to": self.to.display().to_string(),
            "sample_rate": self.sample_rate,
            "ticks": self.ticks,
        })
    }
}

/// What `import` answers: [`ImportResult::to_json`] (the CLI adds `out`).
#[derive(Debug)]
pub struct ImportResponse {
    pub input: PathBuf,
    pub assets_dir: PathBuf,
    pub result: ImportResult,
}

impl Response for ImportResponse {
    fn into_json(self) -> Value {
        self.result.to_json(&self.input, &self.assets_dir)
    }
}

/// A `run` request with its defaults applied and its arguments checked:
/// what `run --watch` reruns on every edit.
#[derive(Debug, Clone)]
pub(crate) struct ResolvedRun {
    pub(crate) scene: PathBuf,
    pub(crate) seed: u64,
    pub(crate) ticks: u64,
    pub(crate) assets_dir: PathBuf,
}

impl RunRequest {
    pub(crate) fn resolve(self, game: &Game) -> Result<ResolvedRun, CliError> {
        Ok(ResolvedRun {
            scene: game.scene_or_default(self.scene)?,
            seed: self.seed.unwrap_or(DEFAULT_SEED),
            ticks: checked_ticks(self.ticks)?,
            assets_dir: game.assets_dir_or_default(self.assets_dir),
        })
    }
}

/// `ticks`, or the default; 0 is `INVALID_TICKS` (see the module doc).
fn checked_ticks(ticks: Option<u64>) -> Result<u64, CliError> {
    match ticks.unwrap_or(DEFAULT_TICKS) {
        0 => Err(CliError::invalid_ticks(0)),
        ticks => Ok(ticks),
    }
}

/// The seven operations both surfaces offer, each from its request.
impl Game {
    /// A request's `scene`, or the game's default scene. With neither,
    /// `INVALID_PARAMS`: the CLI can't get here (clap requires the
    /// argument when there's no default), so only an MCP call that left
    /// `scene` out does.
    fn scene_or_default(&self, scene: Option<PathBuf>) -> Result<PathBuf, CliError> {
        scene.or_else(|| self.default_scene.clone()).ok_or_else(|| {
            CliError::invalid_params(format!(
                "missing field `scene`: '{}' has no default scene, so give one",
                self.name
            ))
        })
    }

    /// A request's `assets_dir`, or the game's.
    fn assets_dir_or_default(&self, assets_dir: Option<PathBuf>) -> PathBuf {
        assets_dir.unwrap_or_else(|| self.assets_dir.clone())
    }

    /// A `scenario`/`scene` pair: at most one, and with neither the game's
    /// [`Game::default_source`]. Both is `SIM_SOURCE_CONFLICT`.
    fn source_or_default(
        &self,
        scenario: Option<String>,
        scene: Option<PathBuf>,
    ) -> Result<SimSource, CliError> {
        match (scenario, scene) {
            (Some(_), Some(_)) => Err(CliError::new(
                "SIM_SOURCE_CONFLICT",
                "specify at most one of `scenario` or `scene`",
            )),
            (_, Some(scene)) => Ok(SimSource::Scene(scene)),
            (Some(scenario), None) => Ok(SimSource::Scenario(scenario)),
            (None, None) => Ok(self.default_source()),
        }
    }

    /// `run` / `weft_run`.
    pub fn run_op(&self, request: RunRequest) -> Result<RunResponse, CliError> {
        let run = request.resolve(self)?;
        self.run_resolved(run, &mut Vec::new())
    }

    /// A resolved `run`, adding the files it reached to `reached` (for
    /// `--watch`, ADR-0081).
    pub(crate) fn run_resolved(
        &self,
        run: ResolvedRun,
        reached: &mut Vec<PathBuf>,
    ) -> Result<RunResponse, CliError> {
        let world = self.run_and_dump_reaching(
            SimSource::Scene(run.scene.clone()),
            run.seed,
            run.ticks,
            &run.assets_dir,
            reached,
        )?;
        Ok(RunResponse {
            scene: run.scene,
            seed: run.seed,
            ticks: run.ticks,
            world,
        })
    }

    /// `test` / `weft_test`.
    pub fn test_op(&self, request: TestRequest) -> Result<TestResponse, CliError> {
        let source = self.source_or_default(request.scenario, request.scene)?;
        let seed = request.seed.unwrap_or(DEFAULT_SEED);
        let ticks = checked_ticks(request.ticks)?;
        let assets_dir = self.assets_dir_or_default(request.assets_dir);
        let label = source.label();
        match self.verify_determinism(source, seed, ticks, &assets_dir) {
            Ok(world) => Ok(TestResponse::Pass {
                source: label,
                seed,
                ticks,
                world,
            }),
            Err(DeterminismResult::Error(e)) => Err(e),
            Err(DeterminismResult::Mismatch(fail)) => Ok(TestResponse::Fail(fail)),
        }
    }

    /// `inspect` / `weft_inspect`.
    pub fn inspect_op(&self, request: InspectRequest) -> Result<InspectResponse, CliError> {
        let (source, seed, ticks) = match request.recording {
            Some(_) if request.scenario.is_some() || request.scene.is_some() => {
                return Err(CliError::new(
                    "SIM_SOURCE_CONFLICT",
                    "specify at most one of `scenario`, `scene` or `recording`",
                ));
            }
            Some(path) => {
                let recording = Recording::load(&path)?;
                (recording.source(), recording.seed, recording.ticks)
            }
            None => (
                self.source_or_default(request.scenario, request.scene)?,
                request.seed.unwrap_or(DEFAULT_SEED),
                request.ticks.unwrap_or(DEFAULT_TICKS),
            ),
        };
        let ticks = checked_ticks(Some(ticks))?;
        let assets_dir = self.assets_dir_or_default(request.assets_dir);
        let world = self.run_and_dump(source, seed, ticks, &assets_dir)?;
        Ok(InspectResponse { world })
    }

    /// `replay` / `weft_replay`.
    pub fn replay_op(&self, request: ReplayRequest) -> Result<ReplayResponse, CliError> {
        let recording = Recording::load(&request.recording)?;
        let ticks = checked_ticks(Some(recording.ticks))?;
        let assets_dir = self.assets_dir_or_default(request.assets_dir);
        let source = recording.source();
        Ok(match recording.dump_every {
            Some(every) => ReplayResponse::Snapshots(self.run_and_dump_snapshots(
                source,
                recording.seed,
                ticks,
                every,
                &assets_dir,
            )?),
            None => ReplayResponse::World(self.run_and_dump(
                source,
                recording.seed,
                ticks,
                &assets_dir,
            )?),
        })
    }

    /// `render` / `weft_render`.
    pub fn render_op(&self, request: RenderRequest) -> Result<RenderResponse, CliError> {
        let scene = self.scene_or_default(request.scene)?;
        let seed = request.seed.unwrap_or(DEFAULT_SEED);
        let ticks = checked_ticks(request.ticks)?;
        let assets_dir = self.assets_dir_or_default(request.assets_dir);
        let (default_width, default_height) = self.render_size();
        let width = request.width.unwrap_or(default_width);
        let height = request.height.unwrap_or(default_height);
        let repeat = engine_render::FrameRepeat {
            frames: request.frames.unwrap_or(DEFAULT_FRAMES),
            moving: request.moving.unwrap_or(false),
            gpu: request.gpu_times.unwrap_or(true),
        };
        let report = self.render_scene_timed(
            &scene,
            seed,
            ticks,
            (width, height),
            &assets_dir,
            &request.to,
            repeat,
        )?;
        Ok(RenderResponse {
            scene,
            to: request.to,
            width,
            height,
            report,
        })
    }

    /// `mix` / `weft_mix`.
    pub fn mix_op(&self, request: MixRequest) -> Result<MixResponse, CliError> {
        let scene = self.scene_or_default(request.scene)?;
        let seed = request.seed.unwrap_or(DEFAULT_SEED);
        let ticks = checked_ticks(request.ticks)?;
        let assets_dir = self.assets_dir_or_default(request.assets_dir);
        let sample_rate = request.sample_rate.unwrap_or(DEFAULT_SAMPLE_RATE);
        self.mix_scene(&scene, seed, ticks, sample_rate, &assets_dir, &request.to)?;
        Ok(MixResponse {
            scene,
            to: request.to,
            sample_rate,
            ticks,
        })
    }

    /// `import` / `weft_import`. Writes no fragment file: the CLI's `--out`
    /// is its own.
    pub fn import_op(&self, request: ImportRequest) -> Result<ImportResponse, CliError> {
        let assets_dir = self.assets_dir_or_default(request.assets_dir);
        let options = ImportOptions {
            prefab: request.prefab,
            kit: request.kit.unwrap_or(false),
            lod: request.lod.unwrap_or(false),
            heightmap: request.heightmap.unwrap_or(false),
        };
        let result = import_asset_with(&request.input, &assets_dir, &options)?;
        Ok(ImportResponse {
            input: request.input,
            assets_dir,
            result,
        })
    }
}

/// The building blocks the operations above run on, parameterized by the
/// `Game` whose registries scene files load against (see ADR-0029): the one
/// implementation of each (ADR-0007), which the operations, `play`,
/// `package` and the engine-registry free functions below all call. They
/// take every argument explicitly and apply no defaults.
impl Game {
    /// Builds `source` into a live `Sim` without dumping it to JSON — what
    /// `render` needs (direct `World` access).
    pub fn build_sim(
        &self,
        source: impl Into<SimSource>,
        seed: u64,
        assets_dir: &Path,
    ) -> Result<Sim, CliError> {
        source
            .into()
            .build(self, seed, assets_dir, &mut Vec::new())
            .map(|(sim, _, _)| sim)
    }

    /// Builds `source`, runs it for `ticks` ticks, and returns the final
    /// world-state JSON dump. The one place build + run + inspect are
    /// joined.
    pub fn run_and_dump(
        &self,
        source: impl Into<SimSource>,
        seed: u64,
        ticks: u64,
        assets_dir: &Path,
    ) -> Result<serde_json::Value, CliError> {
        self.run_and_dump_reaching(source, seed, ticks, assets_dir, &mut Vec::new())
    }

    /// Like `run_and_dump`, but adds every file the run reached to
    /// `reached`, even when it fails: every prefab file the scene read
    /// (ADR-0035) and every `.lua` script it references, but not the scene
    /// path itself — callers already have that. Lets `watch` build its
    /// file-watch set, after a failed run too (ADR-0081), without building
    /// the `Sim` a second time just to ask what files it used.
    pub(crate) fn run_and_dump_reaching(
        &self,
        source: impl Into<SimSource>,
        seed: u64,
        ticks: u64,
        assets_dir: &Path,
        reached: &mut Vec<PathBuf>,
    ) -> Result<serde_json::Value, CliError> {
        let Built {
            mut sim,
            dumpers,
            mut host,
            ..
        } = source
            .into()
            .build_reaching(self, seed, assets_dir, reached)?;
        let components = (self.components)();
        for _ in 0..ticks {
            step_and_dispatch(&mut sim, &dumpers, host.as_mut(), &components)?;
        }
        Ok(engine_core::inspect::sim_to_json(&sim, seed, &dumpers))
    }

    /// Runs `source` for `ticks` ticks, dumping a snapshot every
    /// `dump_every` ticks (plus a final snapshot at the end if it doesn't
    /// already land on a boundary). Returns one JSON value per snapshot, in
    /// tick order.
    pub fn run_and_dump_snapshots(
        &self,
        source: impl Into<SimSource>,
        seed: u64,
        ticks: u64,
        dump_every: u64,
        assets_dir: &Path,
    ) -> Result<Vec<serde_json::Value>, CliError> {
        if dump_every == 0 {
            return Err(CliError::invalid_dump_every());
        }
        let Built {
            mut sim,
            dumpers,
            mut host,
            ..
        } = source.into().build_with_scripts(self, seed, assets_dir)?;
        let components = (self.components)();
        let mut snapshots = Vec::new();
        for t in 1..=ticks {
            step_and_dispatch(&mut sim, &dumpers, host.as_mut(), &components)?;
            if t % dump_every == 0 || t == ticks {
                snapshots.push(engine_core::inspect::sim_to_json(&sim, seed, &dumpers));
            }
        }
        Ok(snapshots)
    }

    /// Builds `scene`, runs it for `ticks` ticks, and renders the final
    /// world state to a `width`x`height` PNG at `to`. The one place scene
    /// build, run, and render are joined, so every `render` CLI command and
    /// `weft_render` share this path (see ADR-0007). Each tick dispatches
    /// the scene's Lua scripts after the systems, exactly as `run`/
    /// `inspect`/`mix`/`play` do, so a render shows the same world state
    /// `inspect` dumps at that tick. Returns what the frame drew: draw
    /// calls, instances and culled drawables per pass (ADR-0055), and how
    /// long it took (ADR-0075).
    #[allow(clippy::too_many_arguments)]
    pub fn render_scene(
        &self,
        scene: &Path,
        seed: u64,
        ticks: u64,
        width: u32,
        height: u32,
        assets_dir: &Path,
        to: &Path,
    ) -> Result<engine_render::RenderReport, CliError> {
        let repeat = engine_render::FrameRepeat::default();
        self.render_scene_timed(scene, seed, ticks, (width, height), assets_dir, to, repeat)
    }

    /// [`Game::render_scene`], rendering `repeat.frames` frames of the
    /// final world on one context (`engine render --frames`, ADR-0075).
    /// More than [`diagnostics::MAX_RENDER_FRAMES`] frames, or none, is
    /// `INVALID_FRAMES`.
    #[allow(clippy::too_many_arguments)]
    pub fn render_scene_timed(
        &self,
        scene: &Path,
        seed: u64,
        ticks: u64,
        (width, height): (u32, u32),
        assets_dir: &Path,
        to: &Path,
        repeat: engine_render::FrameRepeat,
    ) -> Result<engine_render::RenderReport, CliError> {
        if !(1..=diagnostics::MAX_RENDER_FRAMES).contains(&repeat.frames) {
            return Err(CliError::invalid_frames(repeat.frames));
        }
        let Built {
            mut sim,
            dumpers,
            mut host,
            ..
        } = SimSource::Scene(scene.to_path_buf()).build_with_scripts(self, seed, assets_dir)?;
        let components = (self.components)();
        for _ in 0..ticks {
            step_and_dispatch(&mut sim, &dumpers, host.as_mut(), &components)?;
        }
        let environment = sim
            .resources
            .required::<engine_core::EnvironmentSettings>()
            .clone();
        engine_render::render_scene_to_png(
            &sim.world,
            width,
            height,
            assets_dir,
            to,
            environment,
            sim.tick as f64 * f64::from(sim.dt),
            repeat,
        )
        .map_err(|e| CliError::from_render_error(&e))
    }

    /// Builds `scene`, runs it for `ticks` ticks, and writes the resulting
    /// audio mixdown to a WAV file at `to` — audio's equivalent of
    /// `render_scene`, but structurally different in one load-bearing way:
    /// audio unfolds *across* the whole run (looping music from tick 0, a
    /// one-shot at an arbitrary tick), so the `Mixdown` renders `dt`
    /// seconds of samples every tick, interleaved with `step_and_dispatch`,
    /// rather than deferring to a single snapshot at the end the way
    /// `render_scene` does (see ADR-0016). Shared by every `mix` CLI
    /// command and `weft_mix` (see ADR-0007). A sample rate outside
    /// [`diagnostics::SAMPLE_RATES`] fails with `INVALID_SAMPLE_RATE`.
    pub fn mix_scene(
        &self,
        scene: &Path,
        seed: u64,
        ticks: u64,
        sample_rate: u32,
        assets_dir: &Path,
        to: &Path,
    ) -> Result<(), CliError> {
        if !diagnostics::SAMPLE_RATES.contains(&sample_rate) {
            return Err(CliError::invalid_sample_rate(sample_rate));
        }
        let Built {
            mut sim,
            dumpers,
            mut host,
            ..
        } = SimSource::Scene(scene.to_path_buf()).build_with_scripts(self, seed, assets_dir)?;
        sim.resources.insert(engine_audio::AudioState::with_backend(
            engine_audio::AudioBackend::Mix(engine_audio::Mixdown::new(sample_rate)),
        ));
        let components = (self.components)();
        for _ in 0..ticks {
            step_and_dispatch(&mut sim, &dumpers, host.as_mut(), &components)?;
        }
        let state = sim
            .resources
            .get::<engine_audio::AudioState>()
            .expect("inserted immediately above, before any tick could remove it");
        match &state.backend {
            Some(engine_audio::AudioBackend::Mix(mixdown)) => mixdown
                .write_wav(to)
                .map_err(|e| CliError::from_audio_error(&e)),
            _ => unreachable!("mix_scene always inserts a Mix backend before ticking"),
        }
    }

    /// Runs `source` twice with the same seed and asserts the resulting
    /// world-state JSON is byte-identical. This single function backs every
    /// `test` command, `weft_test`, and the `cargo test` regression suite —
    /// there is exactly one implementation of "is this deterministic."
    pub fn verify_determinism(
        &self,
        source: impl Into<SimSource>,
        seed: u64,
        ticks: u64,
        assets_dir: &Path,
    ) -> Result<serde_json::Value, DeterminismResult> {
        let source = source.into();
        let json_a = self
            .run_and_dump(source.clone(), seed, ticks, assets_dir)
            .map_err(DeterminismResult::Error)?;
        let json_b = self
            .run_and_dump(source.clone(), seed, ticks, assets_dir)
            .map_err(DeterminismResult::Error)?;
        if json_a == json_b {
            Ok(json_a)
        } else {
            Err(DeterminismResult::Mismatch(DeterminismFailure {
                source: source.label(),
                json_a,
                json_b,
            }))
        }
    }

    /// Opens a window and plays `scene` live with this game's registries —
    /// see `live::play`.
    #[allow(clippy::too_many_arguments)]
    pub fn play(
        &self,
        scene: &Path,
        seed: u64,
        assets_dir: &Path,
        width: u32,
        height: u32,
        backends: wgpu::Backends,
        max_ticks: Option<u64>,
        frame_times: (bool, bool),
    ) -> Result<live::PlaySummary, CliError> {
        live::play(
            self,
            scene,
            seed,
            assets_dir,
            (width, height),
            backends,
            max_ticks,
            frame_times,
        )
    }
}

// The engine-registry-only entry points the codebase grew up with. Each is
// a one-line delegation to the `Game` method above with `Game::engine()`,
// kept so existing callers (tests, `games/sandbox`) don't churn.

/// `Game::engine().run_and_dump(...)` with the `"assets"` store.
pub fn run_and_dump(
    source: impl Into<SimSource>,
    seed: u64,
    ticks: u64,
) -> Result<serde_json::Value, CliError> {
    run_and_dump_with_assets_dir(source, seed, ticks, Path::new(DEFAULT_ASSETS_DIR))
}

/// `Game::engine().run_and_dump(...)`.
pub fn run_and_dump_with_assets_dir(
    source: impl Into<SimSource>,
    seed: u64,
    ticks: u64,
    assets_dir: &Path,
) -> Result<serde_json::Value, CliError> {
    Game::engine().run_and_dump(source, seed, ticks, assets_dir)
}

/// `Game::engine().run_and_dump_snapshots(...)` with the `"assets"` store.
pub fn run_and_dump_snapshots(
    source: impl Into<SimSource>,
    seed: u64,
    ticks: u64,
    dump_every: u64,
) -> Result<Vec<serde_json::Value>, CliError> {
    run_and_dump_snapshots_with_assets_dir(
        source,
        seed,
        ticks,
        dump_every,
        Path::new(DEFAULT_ASSETS_DIR),
    )
}

/// `Game::engine().run_and_dump_snapshots(...)`.
pub fn run_and_dump_snapshots_with_assets_dir(
    source: impl Into<SimSource>,
    seed: u64,
    ticks: u64,
    dump_every: u64,
    assets_dir: &Path,
) -> Result<Vec<serde_json::Value>, CliError> {
    Game::engine().run_and_dump_snapshots(source, seed, ticks, dump_every, assets_dir)
}

#[derive(Debug, Clone)]
pub struct DeterminismFailure {
    pub source: String,
    pub json_a: serde_json::Value,
    pub json_b: serde_json::Value,
}

/// `Game::engine().verify_determinism(...)` with the `"assets"` store.
pub fn verify_scenario_determinism(
    source: impl Into<SimSource>,
    seed: u64,
    ticks: u64,
) -> Result<serde_json::Value, DeterminismResult> {
    verify_scenario_determinism_with_assets_dir(source, seed, ticks, Path::new(DEFAULT_ASSETS_DIR))
}

/// `Game::engine().verify_determinism(...)`.
pub fn verify_scenario_determinism_with_assets_dir(
    source: impl Into<SimSource>,
    seed: u64,
    ticks: u64,
    assets_dir: &Path,
) -> Result<serde_json::Value, DeterminismResult> {
    Game::engine().verify_determinism(source, seed, ticks, assets_dir)
}

pub enum DeterminismResult {
    Error(CliError),
    Mismatch(DeterminismFailure),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshots_every_zero_ticks_is_a_structured_error() {
        let err = Game::engine()
            .run_and_dump_snapshots(
                SimSource::Scenario("basic".into()),
                1,
                3,
                0,
                Path::new(DEFAULT_ASSETS_DIR),
            )
            .unwrap_err();
        assert_eq!(err.code, "INVALID_DUMP_EVERY");
    }
}
