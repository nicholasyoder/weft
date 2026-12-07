pub mod cli;
pub mod commands;
pub mod diagnostics;
pub mod frame_times;
pub mod game;
pub mod live;
pub mod package;
pub mod recording;
pub mod registry;
pub mod scenarios;
pub mod testbed;
pub mod watch;

/// How `render` repeats a frame to time it (ADR-0075).
pub use engine_render::FrameRepeat;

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
        // Grounded placements onto the terrain (ADR-0075), before the
        // first tick and the tick-0 dump.
        if let SimSource::Scene(path) = self {
            engine_scene::settle_on_ground(&mut sim, path)
                .map_err(|e| CliError::from_scene_error(path, &e))?;
        }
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
    // Scripts see the tick being stepped, as its systems do (ADR-0073):
    // `sim.tick` has already counted it by the time they run.
    let tick = sim.tick;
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
            tick,
            dt: sim.dt,
        });
        if !errors.is_empty() {
            return Err(CliError::from_script_errors(&sim.world, tick, &errors));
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

/// The result of importing one file into the content-addressed asset
/// store: a pasteable scene-text-file fragment plus the content hash(es) it
/// references, for a caller (an MCP tool, say) that wants the hashes
/// directly rather than re-parsing them back out of `fragment`. A glTF
/// import can produce several mesh/skin parts (see ADR-0020) — `mesh_hash`/
/// `skin_hash` from the single-mesh era became `mesh_hashes`/`skin_hashes`
/// accordingly; `texture_hash` stays singular, taken from the first part
/// that has a base-color texture. `parts` describes each glTF part by name
/// (ADR-0057), with its mesh's bounds.
#[derive(Debug, Default)]
pub struct ImportResult {
    pub fragment: String,
    pub mesh_hashes: Vec<String>,
    pub texture_hash: Option<String>,
    pub font_hash: Option<String>,
    pub skin_hashes: Vec<String>,
    pub skeleton_hash: Option<String>,
    pub clip_hash: Option<String>,
    /// Every clip a glTF's animations became, `clip_hash` first
    /// (ADR-0061): `{name, hash, duration}`.
    pub clips: Vec<ImportedClipSummary>,
    pub audio_hash: Option<String>,
    /// Set when importing an `.hdr`/`.exr` environment map (ADR-0025).
    pub environment_map_hash: Option<String>,
    /// Set when importing with `heightmap` (ADR-0070), with its samples
    /// along x and z.
    pub heightmap_hash: Option<String>,
    pub heightmap_samples: Option<[u32; 2]>,
    /// One entry per glTF part, in the fragment's order. Empty for every
    /// other kind of file.
    pub parts: Vec<ImportedPartSummary>,
}

impl ImportResult {
    /// The JSON both `engine import --format json` and `weft_import`
    /// return (ADR-0007, ADR-0057); the CLI adds its `out`.
    pub fn to_json(&self, input: &Path, assets_dir: &Path) -> serde_json::Value {
        serde_json::json!({
            "status": "ok",
            "input": input.display().to_string(),
            "assets_dir": assets_dir.display().to_string(),
            "fragment": self.fragment,
            "mesh_hashes": self.mesh_hashes,
            "texture_hash": self.texture_hash,
            "font_hash": self.font_hash,
            "skin_hashes": self.skin_hashes,
            "skeleton_hash": self.skeleton_hash,
            "clip_hash": self.clip_hash,
            "clips": self.clips,
            "audio_hash": self.audio_hash,
            "environment_map_hash": self.environment_map_hash,
            "heightmap_hash": self.heightmap_hash,
            "heightmap_samples": self.heightmap_samples,
            "parts": self.parts,
        })
    }
}

/// One imported animation clip, as `ImportResult::clips` reports it
/// (ADR-0061).
#[derive(Debug, Clone, serde::Serialize)]
pub struct ImportedClipSummary {
    pub name: String,
    pub hash: String,
    /// Seconds.
    pub duration: f32,
}

/// One imported glTF part, as `ImportResult::parts` reports it (ADR-0057).
#[derive(Debug, Clone, serde::Serialize)]
pub struct ImportedPartSummary {
    /// The part's name in the fragment: an entity's or prefab part's
    /// `name` (in a kit, `primitive` is the part's name, or the prefab has
    /// no parts).
    pub name: String,
    /// Its node's label: in a kit import, the prefab's name.
    pub node: String,
    /// Its label within its node, when the node's mesh has several
    /// primitives.
    pub primitive: Option<String>,
    /// The prefab the part is in: `--prefab`'s name, the node in a kit,
    /// `null` for plain entities.
    pub prefab: Option<String>,
    pub node_index: usize,
    pub node_name: Option<String>,
    pub mesh_name: Option<String>,
    pub material_name: Option<String>,
    pub mesh_hash: String,
    /// The stored mesh's triangle count.
    pub triangles: usize,
    /// Its levels of detail (ADR-0068), with `--lod` and when the mesh is
    /// big enough for any; `null` otherwise. What the fragment's
    /// `MeshRef.lod` holds, plus each level's size and method.
    pub lod: Option<LodSummary>,
    /// The stored mesh's axis-aligned bounds, in the space it was stored
    /// in: the file's model space, or the node's own in a kit.
    pub bounds: BoundsSummary,
    /// The node's world transform in the file (baked into the mesh unless
    /// it's a kit, or the mesh is skinned).
    pub node_transform: NodeTransformSummary,
}

/// A part's levels of detail (ADR-0068), as `ImportedPartSummary::lod`
/// reports them.
#[derive(Debug, Clone, serde::Serialize)]
pub struct LodSummary {
    /// The sphere its screen size is measured by, in the stored mesh's
    /// space: its group's (the file, or a kit's node), shared by the
    /// group's parts so they switch together.
    pub center: [f32; 3],
    pub radius: f32,
    /// Finest first.
    pub levels: Vec<LodLevelSummary>,
    /// The impostor standing in for the part's group below `below`
    /// (ADR-0069), after the levels: its atlases on the group's first
    /// part, nothing (the hashes `null`) on the others.
    pub impostor: Option<ImpostorSummary>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct ImpostorSummary {
    pub below: f32,
    pub color_hash: Option<String>,
    pub normal_hash: Option<String>,
    pub views: Option<u32>,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct LodLevelSummary {
    pub mesh_hash: String,
    pub tangent_hash: Option<String>,
    pub triangles: usize,
    /// `"prune"` (a subset of its small pieces, each scaled up) or
    /// `"simplify"` (edge collapse).
    pub method: &'static str,
    /// A simplified level's geometric error, in the mesh's units; 0 when
    /// pruned.
    pub error: f32,
    /// The screen size below which it's drawn.
    pub below: f32,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct BoundsSummary {
    pub min: [f32; 3],
    pub max: [f32; 3],
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct NodeTransformSummary {
    pub translation: [f32; 3],
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
}

/// How a glTF import is laid out (ADR-0057). The default is one
/// `[[entity]]` per part, each named after its node, with the file's
/// placement baked into the meshes, as before.
#[derive(Debug, Clone, Default)]
pub struct ImportOptions {
    /// Emit one `[prefab.<name>]` with a part per glTF part (or the
    /// components directly, for a one-part file). Meshes are baked as by
    /// default, so the hashes are the default import's.
    pub prefab: Option<String>,
    /// Emit one `[prefab.<node>]` per glTF mesh node, its mesh in the
    /// node's own space (a kit's module at its own origin), its primitives
    /// as parts named after their materials.
    pub kit: bool,
    /// Generate levels of detail for every unskinned part (ADR-0068): each
    /// part's `MeshRef.lod` in the fragment, and `lod` in its summary.
    pub lod: bool,
    /// Import an image as a terrain's heightmap (ADR-0070) rather than a
    /// texture: 16 bits of gray, and a `Terrain` entity as the fragment.
    pub heightmap: bool,
}

impl ImportOptions {
    fn is_default(&self) -> bool {
        self.prefab.is_none() && !self.kit && !self.lod && !self.heightmap
    }

    fn validate(&self) -> Result<(), CliError> {
        if self.prefab.is_some() && self.kit {
            return Err(CliError::invalid_import_options(
                "'prefab' and 'kit' can't be combined: a kit is already one prefab per node",
                serde_json::json!({ "options": ["prefab", "kit"] }),
            ));
        }
        if let Some(name) = &self.prefab {
            let valid = !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
            if !valid {
                return Err(CliError::invalid_import_options(
                    format!("prefab name '{name}' must be non-empty and use only A-Z, a-z, 0-9, '_' and '-'"),
                    serde_json::json!({ "options": ["prefab"], "prefab": name }),
                ));
            }
        }
        Ok(())
    }
}

/// Converts `input` (a glTF file, a loose image file, an HDR environment
/// map, a font file, or an audio file) into
/// `assets_dir`'s content-addressed store and builds a pasteable
/// scene-text-file fragment for it. The one place import + fragment-
/// formatting are joined, so both the `engine import` CLI command and
/// `engine-mcp`'s `import` tool share this path (see ADR-0007). `options`
/// only apply to a glTF file; given for anything else, they're an
/// `IMPORT_INVALID_OPTIONS` error rather than ignored.
pub fn import_asset_with(
    input: &Path,
    assets_dir: &Path,
    options: &ImportOptions,
) -> Result<ImportResult, CliError> {
    options.validate()?;
    let store = engine_assets::AssetStore::new(assets_dir);
    let extension = input
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();

    // A heightmap (ADR-0070) is an image read as heights, never a glTF's
    // option.
    if options.heightmap {
        let image = matches!(
            extension.as_str(),
            "png" | "tif" | "tiff" | "bmp" | "tga" | "webp" | "gif" | "pgm" | "pnm"
        );
        let gltf_options: Vec<&str> = [
            options.prefab.as_ref().map(|_| "prefab"),
            options.kit.then_some("kit"),
            options.lod.then_some("lod"),
        ]
        .into_iter()
        .flatten()
        .collect();
        if !image || !gltf_options.is_empty() {
            let mut given = vec!["heightmap"];
            given.extend(gltf_options);
            return Err(CliError::invalid_import_options(
                format!(
                    "'heightmap' reads a grayscale image (a 16-bit PNG, say) as a terrain's heights, alone; '{}' {}",
                    input.display(),
                    if image { "was given glTF options too" } else { "isn't such an image" }
                ),
                serde_json::json!({
                    "options": given,
                    "path": input.display().to_string(),
                }),
            ));
        }
        let imported = engine_assets::import_heightmap(input, &store)
            .map_err(|e| CliError::from_asset_error(&e))?;
        return Ok(ImportResult {
            fragment: commands::import::heightmap_fragment(&imported),
            heightmap_hash: Some(imported.hash),
            heightmap_samples: Some([imported.width, imported.depth]),
            ..Default::default()
        });
    }

    if !options.is_default() && !matches!(extension.as_str(), "gltf" | "glb") {
        let given: Vec<&str> = [
            options.prefab.as_ref().map(|_| "prefab"),
            options.kit.then_some("kit"),
            options.lod.then_some("lod"),
        ]
        .into_iter()
        .flatten()
        .collect();
        return Err(CliError::invalid_import_options(
            format!(
                "'prefab', 'kit' and 'lod' only apply to a glTF file, not '{}'",
                input.display()
            ),
            serde_json::json!({
                "options": given,
                "path": input.display().to_string(),
            }),
        ));
    }

    match extension.as_str() {
        "gltf" | "glb" => {
            let space = if options.kit {
                engine_assets::MeshSpace::Node
            } else {
                engine_assets::MeshSpace::Model
            };
            let imported = engine_assets::import_gltf_with(
                input,
                &store,
                engine_assets::GltfImportOptions {
                    space,
                    lod: options.lod,
                },
            )
            .map_err(|e| CliError::from_asset_error(&e))?;
            let layout = match (&options.prefab, options.kit) {
                (Some(name), _) => commands::import::Layout::Prefab(name),
                (None, true) => commands::import::Layout::Kit,
                (None, false) => commands::import::Layout::Entities,
            };
            let parts = imported
                .parts
                .iter()
                .map(|p| ImportedPartSummary {
                    name: p.name.clone(),
                    node: p.node.clone(),
                    primitive: p.primitive.clone(),
                    prefab: match layout {
                        commands::import::Layout::Prefab(name) => Some(name.to_string()),
                        commands::import::Layout::Kit => Some(p.node.clone()),
                        commands::import::Layout::Entities => None,
                    },
                    node_index: p.node_index,
                    node_name: p.node_name.clone(),
                    mesh_name: p.mesh_name.clone(),
                    material_name: p.material_name.clone(),
                    mesh_hash: p.mesh_hash.clone(),
                    triangles: p.triangles,
                    lod: p.lod_sphere.map(|sphere| LodSummary {
                        center: sphere.center,
                        radius: sphere.radius,
                        levels: p
                            .lods
                            .iter()
                            .map(|l| LodLevelSummary {
                                mesh_hash: l.mesh_hash.clone(),
                                tangent_hash: l.tangent_hash.clone(),
                                triangles: l.triangles,
                                method: l.method.as_str(),
                                error: l.error,
                                below: l.below,
                            })
                            .collect(),
                        impostor: p.impostor.as_ref().map(|i| ImpostorSummary {
                            below: i.below,
                            color_hash: i.atlas.as_ref().map(|a| a.color_hash.clone()),
                            normal_hash: i.atlas.as_ref().map(|a| a.normal_hash.clone()),
                            views: i.atlas.as_ref().map(|a| a.views),
                        }),
                    }),
                    bounds: BoundsSummary {
                        min: p.bounds.min,
                        max: p.bounds.max,
                    },
                    node_transform: NodeTransformSummary {
                        translation: p.node_transform.translation,
                        rotation: p.node_transform.rotation,
                        scale: p.node_transform.scale,
                    },
                })
                .collect();
            Ok(ImportResult {
                fragment: commands::import::gltf_fragment(&imported, layout),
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
                clips: imported
                    .clips
                    .iter()
                    .map(|c| ImportedClipSummary {
                        name: c.name.clone(),
                        hash: c.hash.clone(),
                        duration: c.duration,
                    })
                    .collect(),
                parts,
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
