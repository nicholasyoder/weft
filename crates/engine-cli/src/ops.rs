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

use std::ops::ControlFlow;
use std::path::{Path, PathBuf};

use engine_core::sim::Sim;
use serde::Deserialize;
use serde_json::{json, Value};

use crate::diagnostics::{self, CliError};
use crate::import::{import_asset_with, ImportOptions, ImportResult, TextureUse};
use crate::recording::{InputTrack, Recording};
use crate::sim::{step_recorded, Built, SimSource};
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
    /// Path to a recording file (ADR-0091): the scene, seed and ticks to
    /// run and every tick's held keys and buttons, mouse motion and
    /// scroll. Conflicts with `scene`; `seed` and `ticks`, when given,
    /// replace the recording's (ticks past its last hold nothing).
    pub recording: Option<PathBuf>,
    /// Seed for the deterministic RNG. Defaults to 1, or the recording's.
    pub seed: Option<u64>,
    /// Number of ticks to run, at least 1. Defaults to 60, or the
    /// recording's.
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
    /// Path to a recording file (ADR-0091): the scenario or scene, seed
    /// and ticks to run and every tick's held keys and buttons, mouse
    /// motion and scroll. Conflicts with `scenario` and `scene`; `seed`
    /// and `ticks`, when given, replace the recording's.
    pub recording: Option<PathBuf>,
    /// Seed for the deterministic RNG. Defaults to 1, or the recording's.
    pub seed: Option<u64>,
    /// Number of ticks to run, at least 1. Defaults to 60, or the
    /// recording's.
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
    /// Path to a recording file (ADR-0091): the scenario or scene, seed
    /// and ticks to run and every tick's held keys and buttons, mouse
    /// motion and scroll. Conflicts with `scenario` and `scene`; `seed`
    /// and `ticks`, when given, replace the recording's.
    pub recording: Option<PathBuf>,
    /// Seed for the deterministic RNG. Defaults to 1, or the recording's.
    pub seed: Option<u64>,
    /// Number of ticks to run, at least 1. Defaults to 60, or the
    /// recording's.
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

/// `render`: a scene file run, then its final world drawn to a PNG; or its
/// frames as it runs, to numbered PNGs or a video (ADR-0129).
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
pub struct RenderRequest {
    /// Path to the scene file to load, run, and render. Optional when the
    /// game has a default scene, which is then used.
    pub scene: Option<PathBuf>,
    /// Path to a recording file (ADR-0091): the scene, seed and ticks to
    /// run and every tick's held keys and buttons, mouse motion and
    /// scroll. Conflicts with `scene`; `seed` and `ticks`, when given,
    /// replace the recording's (ticks past its last hold nothing).
    pub recording: Option<PathBuf>,
    /// Path to write the rendered PNG to. With `from` or `every`, each frame
    /// is numbered: `walk.png` gives `walk_00000.png` and on. An `.mp4` is a
    /// video of them, at the sim's speed, made with `ffmpeg`.
    pub to: PathBuf,
    /// Draw a frame after this many ticks and every `every` from there to
    /// `ticks`, all in one run (ADR-0129). Defaults to `every`.
    pub from: Option<u64>,
    /// How many ticks each frame is after the last. Defaults to 1 with
    /// `from` or an `.mp4`; 2 is 30 frames a second.
    pub every: Option<u64>,
    /// Content-addressed asset store directory. Defaults to the game's
    /// ("assets" for the engine).
    pub assets_dir: Option<PathBuf>,
    /// Seed for the deterministic RNG. Defaults to 1, or the recording's.
    pub seed: Option<u64>,
    /// Number of ticks to run, at least 1. Defaults to 60, or the
    /// recording's.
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
    /// The detail setting (ADR-0092): a factor on every screen size the
    /// camera's levels of detail are chosen by (above 1 finer levels draw
    /// further out), or `"resolution"` for the image's height over 1,080.
    /// Defaults to 1, the importer's budget at any resolution.
    pub detail: Option<DetailParam>,
    /// Alternate viewpoint for this render (ADR-0093): a `Camera` entity's
    /// `SceneName`, the shorthand `[entity:]px,py,pz@tx,ty,tz[@fov]`, or an
    /// object `{position, target, relative_to?, fov_y_degrees?}` that
    /// inherits optical and post-processing settings from the scene's camera.
    pub camera: Option<CameraParam>,
}

/// `render`'s `camera` parameter (ADR-0093): a named `Camera` entity, a
/// shorthand string `[entity:]px,py,pz@tx,ty,tz[@fov]`, or an explicit
/// [`CameraViewSpec`] object.
#[derive(Debug, Clone, PartialEq, Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum CameraParam {
    /// A `Camera` entity's `SceneName`, or shorthand `[entity:]px,py,pz@tx,ty,tz[@fov]`.
    Spec(String),
    /// An explicit viewpoint object, optionally relative to a named entity.
    View(CameraViewSpec),
}

/// An explicit viewpoint for `render` / `weft_render` (ADR-0093).
#[derive(Debug, Clone, PartialEq, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CameraViewSpec {
    /// Camera position `[x, y, z]` (world space, or world offset from `relative_to`).
    pub position: [f64; 3],
    /// Point `[x, y, z]` to look at (world space, or world offset from `relative_to`).
    pub target: [f64; 3],
    /// Optional scene entity whose final `Transform.position` is added to
    /// `position` and `target` in world space.
    #[serde(default)]
    pub relative_to: Option<String>,
    /// Optional vertical field of view in degrees, in `(0, 180)`. Defaults to
    /// the scene camera's (or 45° if the scene has none).
    #[serde(default)]
    pub fov_y_degrees: Option<f64>,
}

impl CameraParam {
    /// Parses the CLI's `--camera`: a JSON object when it starts with `{`,
    /// otherwise a camera name or shorthand string. Validation happens in
    /// [`CameraParam::camera`] so CLI and MCP share one error path.
    pub fn parse(arg: &str) -> Self {
        let trimmed = arg.trim();
        if trimmed.starts_with('{') {
            if let Ok(view) = serde_json::from_str::<CameraViewSpec>(trimmed) {
                return Self::View(view);
            }
        }
        Self::Spec(arg.to_string())
    }

    /// Resolves this parameter into a validated [`engine_render::RenderCamera`],
    /// or `RENDER_INVALID_CAMERA`.
    pub fn camera(&self) -> Result<engine_render::RenderCamera, CliError> {
        let to_vec3 = |arr: [f64; 3], field: &str| -> Result<glam::Vec3, CliError> {
            let v = glam::Vec3::new(arr[0] as f32, arr[1] as f32, arr[2] as f32);
            if !(arr.iter().all(|x| x.is_finite()) && v.is_finite()) {
                return Err(CliError::from_render_error(
                    &engine_render::RenderError::InvalidCamera {
                        entity: engine_render::CAMERA_OVERRIDE_LABEL.to_string(),
                        reason: format!("{field} must be three finite numbers"),
                    },
                ));
            }
            Ok(v)
        };
        match self {
            Self::View(spec) => {
                let position = to_vec3(spec.position, "position")?;
                let target = to_vec3(spec.target, "target")?;
                let fov_y_degrees = match spec.fov_y_degrees {
                    Some(fov) => {
                        let f = fov as f32;
                        if !(fov.is_finite() && f.is_finite()) {
                            return Err(CliError::from_render_error(
                                &engine_render::RenderError::InvalidCamera {
                                    entity: engine_render::CAMERA_OVERRIDE_LABEL.to_string(),
                                    reason: format!(
                                        "fov_y_degrees = {fov} — it must be above 0 and below 180"
                                    ),
                                },
                            ));
                        }
                        Some(f)
                    }
                    None => None,
                };
                let camera = engine_render::RenderCamera::View {
                    position,
                    target,
                    relative_to: spec.relative_to.clone(),
                    fov_y_degrees,
                };
                camera
                    .validate()
                    .map_err(|e| CliError::from_render_error(&e))?;
                Ok(camera)
            }
            Self::Spec(s) => {
                let trimmed = s.trim();
                if trimmed.starts_with('{') {
                    let spec: CameraViewSpec = serde_json::from_str(trimmed).map_err(|e| {
                        CliError::from_render_error(&engine_render::RenderError::InvalidCamera {
                            entity: engine_render::CAMERA_OVERRIDE_LABEL.to_string(),
                            reason: format!("invalid camera JSON: {e}"),
                        })
                    })?;
                    return Self::View(spec).camera();
                }
                trimmed
                    .parse::<engine_render::RenderCamera>()
                    .map_err(|e| CliError::from_render_error(&e))
            }
        }
    }
}

/// `render`'s and `play`'s `detail`: a number, or `"resolution"`.
#[derive(Debug, Clone, PartialEq, Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum DetailParam {
    Scale(f64),
    Mode(String),
}

impl DetailParam {
    /// The CLI's `--detail`: a number, else a mode.
    pub fn parse(arg: &str) -> Self {
        match arg.trim().parse::<f64>() {
            Ok(scale) => Self::Scale(scale),
            Err(_) => Self::Mode(arg.to_string()),
        }
    }

    /// The setting, or `RENDER_INVALID_DETAIL` (`context.detail`).
    pub fn detail(&self) -> Result<engine_render::Detail, CliError> {
        let detail = match self {
            Self::Scale(scale) => engine_render::Detail::Scale(*scale as f32).validate(),
            Self::Mode(mode) => mode.parse(),
        };
        detail.map_err(|e| {
            let given = match self {
                Self::Scale(scale) => json!(scale),
                Self::Mode(mode) => json!(mode),
            };
            CliError::from_render_error(&e).with_context(json!({ "detail": given }))
        })
    }
}

/// `mix`: a scene file run, its audio mixed down to a WAV file.
#[derive(Debug, Clone, Default, Deserialize, schemars::JsonSchema)]
pub struct MixRequest {
    /// Path to the scene file to load, run, and mix down to a WAV file.
    /// Optional when the game has a default scene, which is then used.
    pub scene: Option<PathBuf>,
    /// Path to a recording file (ADR-0091): the scene, seed and ticks to
    /// run and every tick's held keys and buttons, mouse motion and
    /// scroll. Conflicts with `scene`; `seed` and `ticks`, when given,
    /// replace the recording's (ticks past its last hold nothing).
    pub recording: Option<PathBuf>,
    /// Path to write the mixed-down WAV file to.
    pub to: PathBuf,
    /// Content-addressed asset store directory. Defaults to the game's
    /// ("assets" for the engine).
    pub assets_dir: Option<PathBuf>,
    /// Seed for the deterministic RNG. Defaults to 1, or the recording's.
    pub seed: Option<u64>,
    /// Number of ticks to run, at least 1. Defaults to 60, or the
    /// recording's.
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
    /// glTF only: generate levels of detail for every part (ADR-0068,
    /// ADR-0102), and an impostor for each unskinned group of 20,000
    /// triangles or more (ADR-0069), written into each part's `MeshRef.lod` and listed
    /// in `parts[].lod`.
    pub lod: Option<bool>,
    /// Import a grayscale image (a 16-bit PNG, say) as a terrain's
    /// heightmap (ADR-0070), not a texture: `heightmap_hash` and
    /// `heightmap_samples` in the response, and a `Terrain` entity as the
    /// fragment. Alone, not with the glTF options.
    pub heightmap: Option<bool>,
    /// glTF only: an asset store directory holding an earlier import's
    /// skeleton and animation clips. Each of this import's that is the
    /// same within the stored precision is stored as that one, so its hash
    /// stays the one scenes name though another build of a converter moved
    /// its floats' last bits (ADR-0097).
    pub like: Option<PathBuf>,
    /// glTF or image only: the most texels a stored texture may have on
    /// its longest side (ADR-0103). A larger one is averaged down to it,
    /// keeping its proportions; without this each keeps its own size. A
    /// loose image is averaged as color, or as its `texture_use`.
    pub max_texture_size: Option<u32>,
    /// glTF or image only: store textures BC7-compressed with their mips
    /// (ADR-0106), a quarter of the GPU memory. A side that isn't a
    /// multiple of 4 is averaged down to one; a texture under 4 texels a
    /// side is stored as without it. Listed in `compressed_textures`.
    pub compress_textures: Option<bool>,
    /// Image only, with `max_texture_size` or `compress_textures`: what it
    /// holds, `"color"` (the default), `"data"` (roughness, occlusion, a
    /// mask) or `"normal"`. Compressed, it can only be used as that.
    pub texture_use: Option<TextureUse>,
}

/// What `run` answers: `{status: "ok", scene, seed, ticks, world}`, plus
/// `recording` when it ran one.
#[derive(Debug, Clone)]
pub struct RunResponse {
    pub scene: PathBuf,
    pub recording: Option<PathBuf>,
    pub seed: u64,
    pub ticks: u64,
    pub world: Value,
}

impl Response for RunResponse {
    fn into_json(self) -> Value {
        with_recording(
            json!({
                "status": "ok",
                "scene": self.scene.display().to_string(),
                "seed": self.seed,
                "ticks": self.ticks,
                "world": self.world,
            }),
            self.recording,
        )
    }
}

/// `json` with a `recording` key when a request ran one (ADR-0091), and
/// unchanged when it didn't.
fn with_recording(mut json: Value, recording: Option<PathBuf>) -> Value {
    if let Some(recording) = recording {
        json["recording"] = recording.display().to_string().into();
    }
    json
}

/// What `test` answers: a pass with the world dump, or the two dumps that
/// differed.
#[derive(Debug, Clone)]
pub enum TestResponse {
    /// `{status: "pass", source, seed, ticks, world}`.
    Pass {
        source: String,
        recording: Option<PathBuf>,
        seed: u64,
        ticks: u64,
        world: Value,
    },
    /// `{status: "fail", source, reason: "nondeterministic", run_a, run_b}`.
    Fail {
        failure: DeterminismFailure,
        recording: Option<PathBuf>,
    },
}

impl Response for TestResponse {
    fn into_json(self) -> Value {
        match self {
            TestResponse::Pass {
                source,
                recording,
                seed,
                ticks,
                world,
            } => with_recording(
                json!({
                    "status": "pass",
                    "source": source,
                    "seed": seed,
                    "ticks": ticks,
                    "world": world,
                }),
                recording,
            ),
            TestResponse::Fail { failure, recording } => with_recording(
                json!({
                    "status": "fail",
                    "source": failure.source,
                    "reason": "nondeterministic",
                    "run_a": failure.json_a,
                    "run_b": failure.json_b,
                }),
                recording,
            ),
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

/// The most entities, over all its snapshots, a replay answers with in one
/// piece: each takes up to about 18 KB as JSON values, so under 2 GB.
pub const MAX_HELD_SNAPSHOT_ENTITIES: u64 = 100_000;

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
/// detail, stats}`, `stats` being what the frame drew and how long it took,
/// plus `recording` when it ran one, `camera` when an alternate viewpoint
/// was used (ADR-0093) and `sequence` when it drew one (ADR-0129).
#[derive(Debug, Clone)]
pub struct RenderResponse {
    pub scene: PathBuf,
    pub recording: Option<PathBuf>,
    pub to: PathBuf,
    pub width: u32,
    pub height: u32,
    pub detail: engine_render::Detail,
    pub camera: Option<engine_render::RenderCamera>,
    pub sequence: Option<RenderedSequence>,
    pub report: engine_render::RenderReport,
}

/// The frames `render` drew of a run (ADR-0129).
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct RenderedSequence {
    /// Ticks run at the first frame, and between each and the next.
    pub from: u64,
    pub every: u64,
    pub frames: u64,
    /// At which they go by as fast as the sim does.
    pub fps: f64,
    /// Numbered PNGs' names, `walk_%05d.png`, from 0: `ffmpeg -i` takes it.
    /// `null` for a video.
    pub files: Option<String>,
}

impl Response for RenderResponse {
    fn into_json(self) -> Value {
        let mut json = with_recording(
            json!({
                "status": "ok",
                "scene": self.scene.display().to_string(),
                "to": self.to.display().to_string(),
                "width": self.width,
                "height": self.height,
                "detail": self.detail,
                "stats": self.report,
            }),
            self.recording,
        );
        if let Some(camera) = self.camera {
            json["camera"] = serde_json::to_value(camera).expect("RenderCamera serializes");
        }
        if let Some(sequence) = self.sequence {
            json["sequence"] = serde_json::to_value(sequence).expect("it's plain");
        }
        json
    }
}

/// What `mix` answers: `{status: "ok", scene, to, sample_rate, ticks}`,
/// plus `recording` when it ran one.
#[derive(Debug, Clone)]
pub struct MixResponse {
    pub scene: PathBuf,
    pub recording: Option<PathBuf>,
    pub to: PathBuf,
    pub sample_rate: u32,
    pub ticks: u64,
}

impl Response for MixResponse {
    fn into_json(self) -> Value {
        with_recording(
            json!({
                "status": "ok",
                "scene": self.scene.display().to_string(),
                "to": self.to.display().to_string(),
                "sample_rate": self.sample_rate,
                "ticks": self.ticks,
            }),
            self.recording,
        )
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

/// What a request runs, its defaults applied and its arguments checked
/// (ADR-0091): the source, seed and ticks, and every tick's input, which
/// is a recording's when the request gave one and none otherwise.
#[derive(Debug, Clone)]
pub(crate) struct Planned {
    pub(crate) source: SimSource,
    pub(crate) seed: u64,
    pub(crate) ticks: u64,
    pub(crate) inputs: InputTrack,
    pub(crate) recording: Option<PathBuf>,
}

impl Planned {
    /// A request's `recording`, else its `given` source, else `fallback`'s:
    /// at most one of the two (`SIM_SOURCE_CONFLICT`, naming `names`). A
    /// given `seed` or `ticks` replaces the recording's.
    fn new(
        recording: Option<PathBuf>,
        given: Option<SimSource>,
        names: &str,
        seed: Option<u64>,
        ticks: Option<u64>,
        fallback: impl FnOnce() -> Result<SimSource, CliError>,
    ) -> Result<Self, CliError> {
        match (recording, given) {
            (Some(_), Some(_)) => Err(source_conflict(names)),
            (Some(path), None) => {
                let recorded = Recording::load(&path)?;
                Ok(Planned {
                    source: recorded.source(),
                    seed: seed.unwrap_or(recorded.seed),
                    ticks: checked_ticks(Some(ticks.unwrap_or(recorded.ticks)))?,
                    inputs: recorded.track().clone(),
                    recording: Some(path),
                })
            }
            (None, given) => Ok(Planned {
                source: match given {
                    Some(source) => source,
                    None => fallback()?,
                },
                seed: seed.unwrap_or(DEFAULT_SEED),
                ticks: checked_ticks(ticks)?,
                inputs: InputTrack::default(),
                recording: None,
            }),
        }
    }

    /// The scene file `run`, `render` and `mix` (`operation`) take: a
    /// recording of a scenario is `RECORDING_INVALID_SOURCE`.
    fn scene(&self, operation: &str) -> Result<PathBuf, CliError> {
        match &self.source {
            SimSource::Scene(path) => Ok(path.clone()),
            SimSource::Scenario(name) => Err(CliError::recording_needs_scene(
                &self
                    .recording
                    .as_deref()
                    .unwrap_or(Path::new(""))
                    .display()
                    .to_string(),
                operation,
                name,
            )),
        }
    }
}

/// Two sources given where one may be.
fn source_conflict(names: &str) -> CliError {
    CliError::new(
        "SIM_SOURCE_CONFLICT",
        format!("specify at most one of {names}"),
    )
}

/// A `run` request with what can be checked before running checked: what
/// `run --watch` reruns on every edit. A recording is read again on every
/// run, so an edit to it reruns with the edit.
#[derive(Debug, Clone)]
pub(crate) struct ResolvedRun {
    scene: Option<PathBuf>,
    recording: Option<PathBuf>,
    seed: Option<u64>,
    ticks: Option<u64>,
    assets_dir: PathBuf,
}

impl ResolvedRun {
    /// The file the run starts from: the recording, else the scene.
    pub(crate) fn root(&self) -> &Path {
        self.recording
            .as_deref()
            .or(self.scene.as_deref())
            .expect("resolve gives a run a scene or a recording")
    }
}

impl RunRequest {
    pub(crate) fn resolve(self, game: &Game) -> Result<ResolvedRun, CliError> {
        if self.scene.is_some() && self.recording.is_some() {
            return Err(source_conflict("`scene` or `recording`"));
        }
        if self.ticks == Some(0) {
            return Err(CliError::invalid_ticks(0));
        }
        let scene = match self.recording {
            Some(_) => None,
            None => Some(game.scene_or_default(self.scene)?),
        };
        Ok(ResolvedRun {
            scene,
            recording: self.recording,
            seed: self.seed,
            ticks: self.ticks,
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

    /// A `scenario`/`scene` pair as given: at most one
    /// (`SIM_SOURCE_CONFLICT`), and `None` for neither.
    fn source_given(
        scenario: Option<String>,
        scene: Option<PathBuf>,
    ) -> Result<Option<SimSource>, CliError> {
        match (scenario, scene) {
            (Some(_), Some(_)) => Err(source_conflict("`scenario` or `scene`")),
            (_, Some(scene)) => Ok(Some(SimSource::Scene(scene))),
            (Some(scenario), None) => Ok(Some(SimSource::Scenario(scenario))),
            (None, None) => Ok(None),
        }
    }

    /// What a `test` or `inspect` request runs: its recording, scenario or
    /// scene, and with none of them the game's [`Game::default_source`].
    fn plan_source(
        &self,
        recording: Option<PathBuf>,
        scenario: Option<String>,
        scene: Option<PathBuf>,
        seed: Option<u64>,
        ticks: Option<u64>,
    ) -> Result<Planned, CliError> {
        let given = Self::source_given(scenario, scene)?;
        let names = "`scenario`, `scene` or `recording`";
        Planned::new(recording, given, names, seed, ticks, || {
            Ok(self.default_source())
        })
    }

    /// What a `run`, `render` or `mix` request runs: its recording or
    /// scene, else the game's default scene.
    fn plan_scene(
        &self,
        recording: Option<PathBuf>,
        scene: Option<PathBuf>,
        seed: Option<u64>,
        ticks: Option<u64>,
    ) -> Result<Planned, CliError> {
        let given = scene.map(SimSource::Scene);
        let names = "`scene` or `recording`";
        Planned::new(recording, given, names, seed, ticks, || {
            self.scene_or_default(None).map(SimSource::Scene)
        })
    }

    /// `run` / `weft_run`.
    pub fn run_op(&self, request: RunRequest) -> Result<RunResponse, CliError> {
        let run = request.resolve(self)?;
        self.run_resolved(run, &mut Vec::new())
    }

    /// A resolved `run`, adding the files it reached to `reached` (for
    /// `--watch`, ADR-0081): with a recording, the scene it names too.
    pub(crate) fn run_resolved(
        &self,
        run: ResolvedRun,
        reached: &mut Vec<PathBuf>,
    ) -> Result<RunResponse, CliError> {
        let plan = self.plan_scene(run.recording, run.scene, run.seed, run.ticks)?;
        let scene = plan.scene("run")?;
        if plan.recording.is_some() {
            reached.push(scene.clone());
        }
        let world = self.run_and_dump_reaching(
            plan.source.clone(),
            plan.seed,
            plan.ticks,
            &plan.inputs,
            &run.assets_dir,
            reached,
        )?;
        Ok(RunResponse {
            scene,
            recording: plan.recording,
            seed: plan.seed,
            ticks: plan.ticks,
            world,
        })
    }

    /// `test` / `weft_test`.
    pub fn test_op(&self, request: TestRequest) -> Result<TestResponse, CliError> {
        let plan = self.plan_source(
            request.recording,
            request.scenario,
            request.scene,
            request.seed,
            request.ticks,
        )?;
        let assets_dir = self.assets_dir_or_default(request.assets_dir);
        match self.verify_planned(&plan, &assets_dir) {
            Ok(world) => Ok(TestResponse::Pass {
                source: plan.source.label(),
                recording: plan.recording,
                seed: plan.seed,
                ticks: plan.ticks,
                world,
            }),
            Err(DeterminismResult::Error(e)) => Err(e),
            Err(DeterminismResult::Mismatch(failure)) => Ok(TestResponse::Fail {
                failure,
                recording: plan.recording,
            }),
        }
    }

    /// `inspect` / `weft_inspect`.
    pub fn inspect_op(&self, request: InspectRequest) -> Result<InspectResponse, CliError> {
        let plan = self.plan_source(
            request.recording,
            request.scenario,
            request.scene,
            request.seed,
            request.ticks,
        )?;
        let assets_dir = self.assets_dir_or_default(request.assets_dir);
        let world = self.run_and_dump_reaching(
            plan.source,
            plan.seed,
            plan.ticks,
            &plan.inputs,
            &assets_dir,
            &mut Vec::new(),
        )?;
        Ok(InspectResponse { world })
    }

    /// `replay` / `weft_replay`. A recording whose snapshots would come to
    /// more than [`MAX_HELD_SNAPSHOT_ENTITIES`] entities is refused, since
    /// they're all in the answer: see [`Game::replay_each`].
    pub fn replay_op(&self, request: ReplayRequest) -> Result<ReplayResponse, CliError> {
        let mut snapshots = Vec::new();
        let world =
            self.replay_visiting(request, Some(MAX_HELD_SNAPSHOT_ENTITIES), &mut |snapshot| {
                snapshots.push(snapshot);
                ControlFlow::Continue(())
            })?;
        Ok(match world {
            Some(world) => ReplayResponse::World(world),
            None => ReplayResponse::Snapshots(snapshots),
        })
    }

    /// `replay` with each snapshot handed over as it's taken and none kept,
    /// so a long recording of a large scene needs one snapshot's memory.
    /// `each` can stop it. The final world comes back instead, and `each`
    /// is never called, for a recording without `dump_every`.
    pub fn replay_each(
        &self,
        request: ReplayRequest,
        each: &mut dyn FnMut(Value) -> ControlFlow<()>,
    ) -> Result<Option<Value>, CliError> {
        self.replay_visiting(request, None, each)
    }

    fn replay_visiting(
        &self,
        request: ReplayRequest,
        max_entities: Option<u64>,
        each: &mut dyn FnMut(Value) -> ControlFlow<()>,
    ) -> Result<Option<Value>, CliError> {
        let recording = Recording::load(&request.recording)?;
        let ticks = checked_ticks(Some(recording.ticks))?;
        let assets_dir = self.assets_dir_or_default(request.assets_dir);
        let source = recording.source();
        let inputs = recording.track();
        let Some(every) = recording.dump_every else {
            return self
                .run_and_dump_reaching(
                    source,
                    recording.seed,
                    ticks,
                    inputs,
                    &assets_dir,
                    &mut Vec::new(),
                )
                .map(Some);
        };
        self.each_snapshot(
            source,
            recording.seed,
            ticks,
            inputs,
            every,
            &assets_dir,
            max_entities,
            each,
        )?;
        Ok(None)
    }

    /// `render` / `weft_render`.
    pub fn render_op(&self, request: RenderRequest) -> Result<RenderResponse, CliError> {
        let plan = self.plan_scene(
            request.recording,
            request.scene,
            request.seed,
            request.ticks,
        )?;
        let scene = plan.scene("render")?;
        let assets_dir = self.assets_dir_or_default(request.assets_dir);
        let (default_width, default_height) = self.render_size();
        let width = request.width.unwrap_or(default_width);
        let height = request.height.unwrap_or(default_height);
        let camera = request
            .camera
            .as_ref()
            .map(CameraParam::camera)
            .transpose()?;
        let repeat = engine_render::FrameRepeat {
            frames: request.frames.unwrap_or(DEFAULT_FRAMES),
            moving: request.moving.unwrap_or(false),
            gpu: request.gpu_times.unwrap_or(true),
            detail: match &request.detail {
                Some(detail) => detail.detail()?,
                None => {
                    self.detail.validate().map_err(|e| {
                        CliError::from_render_error(&e)
                            .with_context(json!({ "detail": self.detail }))
                    })?;
                    self.detail
                }
            },
            camera: camera.clone(),
        };
        let detail = repeat.detail;
        let wanted = request.from.is_some()
            || request.every.is_some()
            || engine_render::is_video(&request.to);
        let (report, sequence) = if wanted {
            let (report, sequence) = self.render_sequence(
                &scene,
                &plan,
                (request.from, request.every),
                (width, height),
                &assets_dir,
                &request.to,
                &repeat,
            )?;
            (report, Some(sequence))
        } else {
            let report = self.render_with_inputs(
                &scene,
                plan.seed,
                plan.ticks,
                &plan.inputs,
                (width, height),
                &assets_dir,
                &request.to,
                repeat,
            )?;
            (report, None)
        };
        Ok(RenderResponse {
            scene,
            recording: plan.recording,
            to: request.to,
            width,
            height,
            detail,
            camera,
            sequence,
            report,
        })
    }

    /// Runs `plan` once and draws a frame after `from` ticks and every
    /// `every` after that, on one context (ADR-0129). Each is what
    /// `render_with_inputs` draws of that many ticks.
    #[allow(clippy::too_many_arguments)]
    fn render_sequence(
        &self,
        scene: &Path,
        plan: &Planned,
        (from, every): (Option<u64>, Option<u64>),
        (width, height): (u32, u32),
        assets_dir: &Path,
        to: &Path,
        look: &engine_render::FrameRepeat,
    ) -> Result<(engine_render::RenderReport, RenderedSequence), CliError> {
        let every = every.unwrap_or(1);
        let named = if from.is_some() { "from" } else { "every" };
        let from = from.unwrap_or(every);
        let refused = |field, reason: String| Err(CliError::invalid_sequence(field, reason));
        if every == 0 {
            return refused("every", "every must be at least 1 tick, got 0".into());
        }
        if !(1..=plan.ticks).contains(&from) {
            let ticks = plan.ticks;
            return refused(
                named,
                format!("the first frame must be from tick 1 to the last, {ticks}, got {from}"),
            );
        }
        if look.frames != DEFAULT_FRAMES || look.moving {
            let field = if look.moving { "moving" } else { "frames" };
            return refused(
                field,
                format!(
                    "{field} times one world drawn again and again, and a sequence draws \
                     each world once: use one or the other"
                ),
            );
        }
        let Built {
            mut sim,
            dumpers,
            mut host,
            ..
        } = SimSource::Scene(scene.to_path_buf())
            .build_with_scripts(self, plan.seed, assets_dir)?;
        sim.resources
            .insert(engine_core::ViewportSize::new(width, height));
        let components = (self.components)();
        // Its 1/60 is an f32's: 60 a second, and not 59.999998.
        let per_second = (1000.0 / f64::from(sim.dt)).round();
        let fps = (per_second as u64, 1000 * every);
        let failed = |e: engine_render::RenderError| CliError::from_render_error(&e);
        let mut sequence = engine_render::Sequence::new((width, height), assets_dir, to, fps, look)
            .map_err(failed)?;
        let mut frames = 0;
        for ran in 1..=plan.ticks {
            step_recorded(&mut sim, &dumpers, host.as_mut(), &components, &plan.inputs)?;
            if ran < from || (ran - from) % every != 0 {
                continue;
            }
            let resources = &sim.resources;
            let environment = resources.required::<engine_core::EnvironmentSettings>();
            sequence
                .frame(
                    &sim.world,
                    environment.clone(),
                    sim.tick as f64 * f64::from(sim.dt),
                    resources.required::<engine_core::Fluids>().clone(),
                )
                .map_err(failed)?;
            frames += 1;
        }
        let report = sequence.finish().map_err(failed)?;
        let files = (!engine_render::is_video(to))
            .then(|| engine_render::numbered_pattern(to).display().to_string());
        let sequence = RenderedSequence {
            from,
            every,
            frames,
            fps: fps.0 as f64 / fps.1 as f64,
            files,
        };
        Ok((report, sequence))
    }

    /// `mix` / `weft_mix`.
    pub fn mix_op(&self, request: MixRequest) -> Result<MixResponse, CliError> {
        let plan = self.plan_scene(
            request.recording,
            request.scene,
            request.seed,
            request.ticks,
        )?;
        let scene = plan.scene("mix")?;
        let assets_dir = self.assets_dir_or_default(request.assets_dir);
        let sample_rate = request.sample_rate.unwrap_or(DEFAULT_SAMPLE_RATE);
        self.mix_with_inputs(
            &scene,
            plan.seed,
            plan.ticks,
            &plan.inputs,
            sample_rate,
            &assets_dir,
            &request.to,
        )?;
        Ok(MixResponse {
            scene,
            recording: plan.recording,
            to: request.to,
            sample_rate,
            ticks: plan.ticks,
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
            like: request.like,
            max_texture_size: request.max_texture_size,
            compress_textures: request.compress_textures.unwrap_or(false),
            texture_use: request.texture_use,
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
        let none = InputTrack::default();
        self.run_and_dump_reaching(source, seed, ticks, &none, assets_dir, &mut Vec::new())
    }

    /// Like `run_and_dump`, with each tick's input from `inputs` (a
    /// recording's, ADR-0091), and adding every file the run reached to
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
        inputs: &InputTrack,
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
            step_recorded(&mut sim, &dumpers, host.as_mut(), &components, inputs)?;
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
        let mut snapshots = Vec::new();
        self.each_snapshot(
            source,
            seed,
            ticks,
            &InputTrack::default(),
            dump_every,
            assets_dir,
            Some(MAX_HELD_SNAPSHOT_ENTITIES),
            &mut |snapshot| {
                snapshots.push(snapshot);
                ControlFlow::Continue(())
            },
        )?;
        Ok(snapshots)
    }

    /// Runs `source`, handing `each` a snapshot every `dump_every` ticks
    /// and one at the end, until it says to stop. Refuses, before the first
    /// tick, a run whose snapshots would come to more than `max_entities`
    /// (counted from the entities it starts with).
    #[allow(clippy::too_many_arguments)]
    fn each_snapshot(
        &self,
        source: impl Into<SimSource>,
        seed: u64,
        ticks: u64,
        inputs: &InputTrack,
        dump_every: u64,
        assets_dir: &Path,
        max_entities: Option<u64>,
        each: &mut dyn FnMut(Value) -> ControlFlow<()>,
    ) -> Result<(), CliError> {
        if dump_every == 0 {
            return Err(CliError::invalid_dump_every());
        }
        let Built {
            mut sim,
            dumpers,
            mut host,
            ..
        } = source.into().build_with_scripts(self, seed, assets_dir)?;
        if let Some(max) = max_entities {
            let entities = u64::from(sim.world.len());
            let snapshots = ticks.div_ceil(dump_every);
            if entities.saturating_mul(snapshots) > max {
                return Err(CliError::replay_too_large(entities, snapshots, max));
            }
        }
        let components = (self.components)();
        for t in 1..=ticks {
            step_recorded(&mut sim, &dumpers, host.as_mut(), &components, inputs)?;
            if t % dump_every == 0 || t == ticks {
                let snapshot = engine_core::inspect::sim_to_json(&sim, seed, &dumpers);
                if each(snapshot).is_break() {
                    break;
                }
            }
        }
        Ok(())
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
        size: (u32, u32),
        assets_dir: &Path,
        to: &Path,
        repeat: engine_render::FrameRepeat,
    ) -> Result<engine_render::RenderReport, CliError> {
        let none = InputTrack::default();
        self.render_with_inputs(scene, seed, ticks, &none, size, assets_dir, to, repeat)
    }

    /// [`Game::render_scene_timed`] with each tick's input from `inputs`
    /// (a recording's, ADR-0091): a frame of a walk.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render_with_inputs(
        &self,
        scene: &Path,
        seed: u64,
        ticks: u64,
        inputs: &InputTrack,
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
        sim.resources
            .insert(engine_core::ViewportSize::new(width, height));
        let components = (self.components)();
        for _ in 0..ticks {
            step_recorded(&mut sim, &dumpers, host.as_mut(), &components, inputs)?;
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
            sim.resources.required::<engine_core::Fluids>().clone(),
            repeat,
        )
        .map_err(|e| CliError::from_render_error(&e))
    }

    /// Builds `scene`, runs it for `ticks` ticks, and writes the resulting
    /// audio mixdown to a WAV file at `to` — audio's equivalent of
    /// `render_scene`, but structurally different in one load-bearing way:
    /// audio unfolds *across* the whole run (looping music from tick 0, a
    /// one-shot at an arbitrary tick), so the `Mixdown` renders `dt`
    /// seconds of samples every tick, interleaved with the steps,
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
        let none = InputTrack::default();
        self.mix_with_inputs(scene, seed, ticks, &none, sample_rate, assets_dir, to)
    }

    /// [`Game::mix_scene`] with each tick's input from `inputs`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn mix_with_inputs(
        &self,
        scene: &Path,
        seed: u64,
        ticks: u64,
        inputs: &InputTrack,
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
            step_recorded(&mut sim, &dumpers, host.as_mut(), &components, inputs)?;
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
        let plan = Planned {
            source: source.into(),
            seed,
            ticks,
            inputs: InputTrack::default(),
            recording: None,
        };
        self.verify_planned(&plan, assets_dir)
    }

    /// [`Game::verify_determinism`] of what a request planned, its inputs
    /// included.
    fn verify_planned(
        &self,
        plan: &Planned,
        assets_dir: &Path,
    ) -> Result<serde_json::Value, DeterminismResult> {
        let run = || {
            let (source, inputs) = (plan.source.clone(), &plan.inputs);
            self.run_and_dump_reaching(
                source,
                plan.seed,
                plan.ticks,
                inputs,
                assets_dir,
                &mut Vec::new(),
            )
            .map_err(DeterminismResult::Error)
        };
        let source = &plan.source;
        let json_a = run()?;
        let json_b = run()?;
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
        detail: engine_render::Detail,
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
            detail,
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
