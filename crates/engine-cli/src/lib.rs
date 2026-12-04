pub mod cli;
pub mod commands;
pub mod diagnostics;
pub mod game;
pub mod live;
pub mod package;
pub mod recording;
pub mod registry;
pub mod scenarios;
pub mod watch;

use std::path::{Path, PathBuf};

use diagnostics::CliError;
use engine_core::inspect::ComponentDumper;
use engine_core::sim::Sim;
use engine_core::Input;
use engine_scene::ComponentRegistry;
use engine_script::{DispatchCtx, Script, ScriptHost};
pub use game::Game;

/// Where a `Sim` comes from: a hardcoded Rust scenario (Phase 0) or a
/// text scene file (Phase 1). Every CLI command that runs a simulation
/// takes one of these so `test`/`inspect`/`run`/`replay` share one
/// build-and-error path regardless of source.
#[derive(Clone)]
pub enum SimSource {
    Scenario(String),
    Scene(PathBuf),
}

impl From<&str> for SimSource {
    fn from(name: &str) -> Self {
        SimSource::Scenario(name.to_string())
    }
}

impl From<String> for SimSource {
    fn from(name: String) -> Self {
        SimSource::Scenario(name)
    }
}

impl SimSource {
    /// Human-readable label for messages and diagnostics — a scenario name
    /// or a scene file path.
    pub fn label(&self) -> String {
        match self {
            SimSource::Scenario(name) => name.clone(),
            SimSource::Scene(path) => path.display().to_string(),
        }
    }

    /// `assets_dir` is inserted into the built `Sim`'s `Resources` as
    /// `engine_core::AssetsDir` — `animation_step` is the first per-tick
    /// simulation system needing read access to the content store, so
    /// every `Sim`, not just rendering commands, now carries this (see
    /// ADR-0015).
    ///
    /// A `Scene` loads against `game`'s registries; a `Scenario` is one of
    /// the engine's hardcoded Rust scenarios and ignores them.
    ///
    /// Also returns the prefab files a scene read (ADR-0035), which
    /// `--watch` reruns on; always empty for a scenario.
    fn build(
        &self,
        game: &Game,
        seed: u64,
        assets_dir: &Path,
    ) -> Result<(Sim, Vec<ComponentDumper>, Vec<PathBuf>), CliError> {
        let (mut sim, dumpers, prefab_files) = match self {
            SimSource::Scenario(name) => {
                let s = scenarios::find(name).ok_or_else(|| CliError::unknown_scenario(name))?;
                // `Sim::new` already seeds `AudioSettings`/`EnvironmentSettings`
                // defaults, so a hardcoded scenario — which never goes through
                // `engine_scene::load`'s `[audio]`/`[environment]` tables — gets
                // them for free, same as `AssetsDir` below.
                let sim = (s.build)(seed);
                (sim, s.dumpers.to_vec(), Vec::new())
            }
            SimSource::Scene(path) => {
                engine_scene::load_with_files(path, seed, &(game.components)(), &(game.systems)())
                    .map_err(|e| CliError::from_scene_error(path, &e))?
            }
        };
        sim.resources
            .insert(engine_core::AssetsDir(assets_dir.to_path_buf()));
        Ok((sim, dumpers, prefab_files))
    }

    /// Like `build`, but also scans the built world for `Script` components
    /// (per ADR-0006) and — if any are found — loads a `ScriptHost` with
    /// every distinct referenced `.lua` file. Scenes/scenarios with no
    /// `Script` components pay nothing extra: `host` comes back `None`.
    fn build_with_scripts(
        &self,
        game: &Game,
        seed: u64,
        assets_dir: &Path,
    ) -> Result<Built, CliError> {
        let (sim, dumpers, prefab_files) = self.build(game, seed, assets_dir)?;
        let host = build_script_host(&sim, game.script_root.as_deref())?;
        Ok(Built {
            sim,
            dumpers,
            host,
            prefab_files,
        })
    }
}

/// What `SimSource::build_with_scripts` hands the batch commands: the `Sim`,
/// its dumpers, its script host (if any entity has a `Script`), and the
/// prefab files its scene read (ADR-0035), for `--watch`.
struct Built {
    sim: Sim,
    dumpers: Vec<ComponentDumper>,
    host: Option<ScriptHost>,
    prefab_files: Vec<PathBuf>,
}

/// Scans `sim`'s world for `Script` components (per ADR-0006) and, if any
/// are found, loads a `ScriptHost` with every distinct referenced `.lua`
/// file. A world with no `Script` components pays nothing extra: this
/// returns `None`. Shared by `SimSource::build_with_scripts` (batch
/// commands) and `live::play` (see ADR-0013), which builds its `Sim` via a
/// caller-supplied registry rather than `SimSource`, so it can't just call
/// `build_with_scripts` itself.
///
/// Each file is read from [`script_file`]`(script_root, path)`, so a
/// packaged game's relative script paths resolve against its package
/// (ADR-0044) rather than the working directory.
pub(crate) fn build_script_host(
    sim: &Sim,
    script_root: Option<&Path>,
) -> Result<Option<ScriptHost>, CliError> {
    let mut paths: Vec<String> = sim
        .world
        .query::<&Script>()
        .iter()
        .map(|(_, s)| s.path.clone())
        .collect();
    if paths.is_empty() {
        return Ok(None);
    }
    paths.sort();
    paths.dedup();

    let mut host = ScriptHost::new().map_err(|e| CliError::from_script_error(&e))?;
    for path in &paths {
        host.load_file_from(path.as_ref(), &script_file(script_root, path.as_ref()))
            .map_err(|e| CliError::from_script_error(&e))?;
    }
    Ok(Some(host))
}

/// Where a scene's `Script.path` actually is: `path` itself when it's
/// absolute or there's no `script_root` (the working directory, as scripts
/// always resolved), else joined onto the root — a packaged game's
/// directory (ADR-0044).
pub fn script_file(script_root: Option<&Path>, path: &Path) -> PathBuf {
    match script_root {
        Some(root) if path.is_relative() => root.join(path),
        _ => path.to_path_buf(),
    }
}

/// Advances `sim` by one tick, then — if `host` is present — dispatches
/// every `Script`-tagged entity's function once. Any dispatch errors (there
/// may be more than one — `ScriptHost::dispatch` deliberately doesn't stop
/// at the first) become a hard `CliError` via `from_script_errors`, the same
/// failure posture as any other bad scene: `test`/`run`/`replay` are meant
/// to fail loudly, not limp on with partially-applied script output.
/// `watch` mode (see `watch.rs`) handles the "don't crash on a bad edit"
/// requirement at a different layer, by catching this `Err` per rerun
/// instead of suppressing it here.
pub(crate) fn step_and_dispatch(
    sim: &mut Sim,
    dumpers: &[ComponentDumper],
    host: Option<&mut ScriptHost>,
    components: &ComponentRegistry,
) -> Result<(), CliError> {
    step_and_dispatch_with_input(sim, dumpers, host, components, &Input::default())
}

/// Like `step_and_dispatch`, but takes a live `Input` instead of always
/// using an empty default — what `live::play` needs (see ADR-0013) so
/// scripts can see the same keyboard state native systems already read via
/// `Resources`. Batch commands (`run`/`test`/`inspect`/`replay`) have no
/// live input source, so `step_and_dispatch` just forwards a fixed, empty
/// default here — deterministic, not undefined.
pub(crate) fn step_and_dispatch_with_input(
    sim: &mut Sim,
    dumpers: &[ComponentDumper],
    host: Option<&mut ScriptHost>,
    components: &ComponentRegistry,
    input: &Input,
) -> Result<(), CliError> {
    sim.step()
        .map_err(|(name, e)| CliError::from_system_error(&name, sim.tick, &e))?;
    if let Some(host) = host {
        let errors = host.dispatch(DispatchCtx {
            world: &mut sim.world,
            components,
            dumpers,
            rng: &mut sim.rng,
            input,
            resources: &mut sim.resources,
            tick: sim.tick,
            dt: sim.dt,
        });
        if !errors.is_empty() {
            return Err(CliError::from_script_errors(&errors));
        }
    }
    Ok(())
}

/// The default asset store directory every batch command used before any
/// of it needed one — kept as one named constant so the many `_with_
/// assets_dir`-less wrappers below (and `Game::new`) stay in sync.
pub(crate) const DEFAULT_ASSETS_DIR: &str = "assets";

/// Every simulation-running operation, parameterized by the `Game` whose
/// registries scene files load against (see ADR-0029). These are the one
/// implementation of each operation (ADR-0007): the CLI's `commands::*`,
/// `engine-mcp`'s tools, and the engine-registry free functions below all
/// call through here.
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
            .build(self, seed, assets_dir)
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
        self.run_and_dump_with_watch_paths(source, seed, ticks, assets_dir)
            .map(|(json, _)| json)
    }

    /// Like `run_and_dump`, but also returns every distinct `.lua` script
    /// path loaded along the way, and every prefab file the scene read
    /// (ADR-0035), but not the scene path itself — callers already have
    /// that. Lets `watch` build its file-watch set without building the
    /// `Sim` a second time just to ask what files it used.
    pub(crate) fn run_and_dump_with_watch_paths(
        &self,
        source: impl Into<SimSource>,
        seed: u64,
        ticks: u64,
        assets_dir: &Path,
    ) -> Result<(serde_json::Value, Vec<PathBuf>), CliError> {
        let Built {
            mut sim,
            dumpers,
            mut host,
            prefab_files,
        } = source.into().build_with_scripts(self, seed, assets_dir)?;
        let components = (self.components)();
        for _ in 0..ticks {
            step_and_dispatch(&mut sim, &dumpers, host.as_mut(), &components)?;
        }
        let mut paths: Vec<PathBuf> = host
            .as_ref()
            .map(|h| h.loaded_paths().map(|p| self.script_file(p)).collect())
            .unwrap_or_default();
        paths.extend(prefab_files);
        let json = engine_core::inspect::sim_to_json(&sim, seed, &dumpers);
        Ok((json, paths))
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
    /// calls, instances and culled drawables per pass (ADR-0055).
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
    ) -> Result<engine_render::RenderStats, CliError> {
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
        engine_render::render_scene_to_png(&sim.world, width, height, assets_dir, to, environment)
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
    /// command and `weft_mix` (see ADR-0007).
    pub fn mix_scene(
        &self,
        scene: &Path,
        seed: u64,
        ticks: u64,
        sample_rate: u32,
        assets_dir: &Path,
        to: &Path,
    ) -> Result<(), CliError> {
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
    ) -> Result<(), CliError> {
        live::play(
            scene,
            seed,
            assets_dir,
            &(self.components)(),
            &(self.systems)(),
            width,
            height,
            backends,
            max_ticks,
            self.script_root.as_deref(),
        )
    }
}

// The engine-registry-only entry points the codebase grew up with. Each is
// a one-line delegation to the `Game` method above with `Game::engine()`,
// kept so existing callers (tests, `games/sandbox`) don't churn.

/// `Game::engine().build_sim(...)` with the `"assets"` store.
pub fn build_sim(source: impl Into<SimSource>, seed: u64) -> Result<Sim, CliError> {
    build_sim_with_assets_dir(source, seed, Path::new(DEFAULT_ASSETS_DIR))
}

/// `Game::engine().build_sim(...)`.
pub fn build_sim_with_assets_dir(
    source: impl Into<SimSource>,
    seed: u64,
    assets_dir: &Path,
) -> Result<Sim, CliError> {
    Game::engine().build_sim(source, seed, assets_dir)
}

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

/// `Game::engine().render_scene(...)`.
#[allow(clippy::too_many_arguments)]
pub fn render_scene(
    scene: &Path,
    seed: u64,
    ticks: u64,
    width: u32,
    height: u32,
    assets_dir: &Path,
    to: &Path,
) -> Result<engine_render::RenderStats, CliError> {
    Game::engine().render_scene(scene, seed, ticks, width, height, assets_dir, to)
}

/// `Game::engine().mix_scene(...)`.
pub fn mix_scene(
    scene: &Path,
    seed: u64,
    ticks: u64,
    sample_rate: u32,
    assets_dir: &Path,
    to: &Path,
) -> Result<(), CliError> {
    Game::engine().mix_scene(scene, seed, ticks, sample_rate, assets_dir, to)
}

/// The result of importing one file into the content-addressed asset
/// store: a pasteable scene-text-file fragment plus the content hash(es) it
/// references, for a caller (an MCP tool, say) that wants the hashes
/// directly rather than re-parsing them back out of `fragment`. A glTF
/// import can produce several mesh/skin parts (see ADR-0020) — `mesh_hash`/
/// `skin_hash` from the single-mesh era became `mesh_hashes`/`skin_hashes`
/// accordingly; `texture_hash` stays singular, taken from the first part
/// that has a base-color texture (a caller that needs every part's own
/// texture should read `fragment` directly).
#[derive(Debug, Default)]
pub struct ImportResult {
    pub fragment: String,
    pub mesh_hashes: Vec<String>,
    pub texture_hash: Option<String>,
    pub font_hash: Option<String>,
    pub skin_hashes: Vec<String>,
    pub skeleton_hash: Option<String>,
    pub clip_hash: Option<String>,
    pub audio_hash: Option<String>,
    /// Set when importing an `.hdr`/`.exr` environment map (ADR-0025).
    pub environment_map_hash: Option<String>,
}

/// Converts `input` (a glTF file, a loose image file, an HDR environment
/// map, a font file, or an audio file) into
/// `assets_dir`'s content-addressed store and builds a pasteable
/// scene-text-file fragment for it. The one place import + fragment-
/// formatting are joined, so both the `engine import` CLI command and
/// `engine-mcp`'s `import` tool share this path (see ADR-0007).
pub fn import_asset(input: &Path, assets_dir: &Path) -> Result<ImportResult, CliError> {
    let store = engine_assets::AssetStore::new(assets_dir);
    let extension = input
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();

    match extension.as_str() {
        "gltf" | "glb" => {
            let imported = engine_assets::import_gltf(input, &store)
                .map_err(|e| CliError::from_asset_error(&e))?;
            Ok(ImportResult {
                fragment: commands::import::gltf_fragment(&imported),
                mesh_hashes: imported.parts.iter().map(|p| p.mesh_hash.clone()).collect(),
                texture_hash: imported.parts.iter().find_map(|p| p.texture_hash.clone()),
                font_hash: None,
                skin_hashes: imported
                    .parts
                    .iter()
                    .filter_map(|p| p.skin_hash.clone())
                    .collect(),
                skeleton_hash: imported.skeleton_hash.clone(),
                clip_hash: imported.clip_hash.clone(),
                ..Default::default()
            })
        }
        "png" | "jpg" | "jpeg" | "bmp" | "gif" | "tga" | "webp" => {
            let hash = engine_assets::import_texture(input, &store)
                .map_err(|e| CliError::from_asset_error(&e))?;
            Ok(ImportResult {
                fragment: commands::import::texture_fragment(&hash),
                texture_hash: Some(hash),
                ..Default::default()
            })
        }
        "hdr" | "exr" => {
            let hash = engine_assets::import_environment_map(input, &store)
                .map_err(|e| CliError::from_asset_error(&e))?;
            Ok(ImportResult {
                fragment: commands::import::environment_map_fragment(&hash),
                environment_map_hash: Some(hash),
                ..Default::default()
            })
        }
        "ttf" | "otf" => {
            let hash = engine_assets::import_font(input, &store)
                .map_err(|e| CliError::from_asset_error(&e))?;
            Ok(ImportResult {
                fragment: commands::import::font_fragment(&hash),
                font_hash: Some(hash),
                ..Default::default()
            })
        }
        "wav" | "ogg" => {
            let hash = engine_assets::import_audio(input, &store)
                .map_err(|e| CliError::from_asset_error(&e))?;
            Ok(ImportResult {
                fragment: commands::import::audio_fragment(&hash),
                audio_hash: Some(hash),
                ..Default::default()
            })
        }
        other => Err(CliError::unsupported_import_extension(input, other)),
    }
}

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
