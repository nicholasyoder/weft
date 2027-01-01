//! Building a `Sim` from a scenario or scene file, and stepping it: the
//! one build-and-step path every operation (`ops`) and `play` share.

use std::path::{Path, PathBuf};

use engine_core::inspect::ComponentDumper;
use engine_core::sim::Sim;
use engine_core::Input;
use engine_scene::{ComponentRegistry, Prefabs};
use engine_script::{DispatchCtx, Script, ScriptHost};

use crate::diagnostics::CliError;
use crate::recording::InputTrack;
use crate::{scenarios, Game};

/// Where a `Sim` comes from: a hardcoded Rust scenario (Phase 0) or a
/// text scene file (Phase 1). Every CLI command that runs a simulation
/// takes one of these so `test`/`inspect`/`run`/`replay` share one
/// build-and-error path regardless of source.
#[derive(Debug, Clone)]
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
    /// Also returns the prefab files a scene read (ADR-0035). Every file
    /// the build reached goes into `reached` too, even when it fails: the
    /// prefab files (a broken or missing one included), for `--watch`
    /// (ADR-0081). Always empty for a scenario.
    pub(crate) fn build(
        &self,
        game: &Game,
        seed: u64,
        assets_dir: &Path,
        reached: &mut Vec<PathBuf>,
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
                let mut files = Vec::new();
                let loaded = engine_scene::load_reaching(
                    path,
                    seed,
                    &(game.components)(),
                    &(game.systems)(),
                    &mut files,
                );
                reached.extend(files.iter().cloned());
                let (sim, dumpers) = loaded.map_err(|e| CliError::from_scene_error(path, &e))?;
                (sim, dumpers, files)
            }
        };
        sim.resources
            .insert(engine_core::AssetsDir(assets_dir.to_path_buf()));
        // `render` and `play` put their own over it (ADR-0123).
        let (width, height) = game.render_size();
        sim.resources
            .insert(engine_core::ViewportSize::new(width, height));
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
    /// Every batch command and `play` build through here.
    pub(crate) fn build_with_scripts(
        &self,
        game: &Game,
        seed: u64,
        assets_dir: &Path,
    ) -> Result<Built, CliError> {
        self.build_reaching(game, seed, assets_dir, &mut Vec::new())
    }

    /// [`SimSource::build_with_scripts`], adding every file the build
    /// reached to `reached`, even when it fails: the prefab files, then
    /// the scripts the world references (one that fails to load
    /// included), each as [`script_file`] resolves it.
    pub(crate) fn build_reaching(
        &self,
        game: &Game,
        seed: u64,
        assets_dir: &Path,
        reached: &mut Vec<PathBuf>,
    ) -> Result<Built, CliError> {
        let (sim, dumpers, prefab_files) = self.build(game, seed, assets_dir, reached)?;
        let scripts = script_paths(&sim);
        let root = game.script_root.as_deref();
        reached.extend(scripts.iter().map(|p| script_file(root, p.as_ref())));
        let host = load_script_host(&scripts, root)?;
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
/// prefab files its scene read (ADR-0035), for packaging.
pub(crate) struct Built {
    pub(crate) sim: Sim,
    pub(crate) dumpers: Vec<ComponentDumper>,
    pub(crate) host: Option<ScriptHost>,
    pub(crate) prefab_files: Vec<PathBuf>,
}

/// Every distinct `Script.path` in `sim`'s world (per ADR-0006) and in the
/// prefabs it may spawn (ADR-0120), sorted.
pub(crate) fn script_paths(sim: &Sim) -> Vec<String> {
    let spawnable = sim.resources.get::<Prefabs>().map(Prefabs::samples);
    let mut paths: Vec<String> = Vec::new();
    for world in [Some(&sim.world), spawnable].into_iter().flatten() {
        paths.extend(world.query::<&Script>().iter().map(|(_, s)| s.path.clone()));
    }
    paths.sort();
    paths.dedup();
    paths
}

/// A `ScriptHost` with every one of `paths` loaded, or `None` when there
/// are none: a world with no `Script` components pays nothing extra.
///
/// Each file is read from [`script_file`]`(script_root, path)`, so a
/// packaged game's relative script paths resolve against its package
/// (ADR-0044) rather than the working directory.
fn load_script_host(
    paths: &[String],
    script_root: Option<&Path>,
) -> Result<Option<ScriptHost>, CliError> {
    if paths.is_empty() {
        return Ok(None);
    }
    let mut host = ScriptHost::new().map_err(|e| CliError::from_script_error(&e))?;
    for path in paths {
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

/// Advances `sim` by one tick with that tick's input from `inputs` (a
/// recording's, ADR-0091; none without one): the `Input` is inserted into
/// `Resources`, replacing the previous tick's, so motion and scroll never
/// repeat, and handed to scripts, as `play` does for live input. Then, if
/// `host` is present, every `Script`-tagged entity's function runs once.
/// Any dispatch errors (there may be more than one — `ScriptHost::dispatch`
/// deliberately doesn't stop at the first) become a hard `CliError` via
/// `from_script_errors`, the same failure posture as any other bad scene:
/// `test`/`run`/`replay` are meant to fail loudly, not limp on with
/// partially-applied script output. `watch` mode (see `watch.rs`) handles
/// the "don't crash on a bad edit" requirement at a different layer, by
/// catching this `Err` per rerun instead of suppressing it here.
pub(crate) fn step_recorded(
    sim: &mut Sim,
    dumpers: &[ComponentDumper],
    host: Option<&mut ScriptHost>,
    components: &ComponentRegistry,
    inputs: &InputTrack,
) -> Result<(), CliError> {
    let input = inputs.input(sim.tick);
    sim.resources.insert(input.clone());
    step_and_dispatch_with_input(sim, dumpers, host, components, &input)
}

/// Steps one tick and dispatches scripts with `input`, which the caller
/// has already put in `Resources`: the live loop's (see ADR-0013), or a
/// recording's through [`step_recorded`].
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
        // What a script moved takes its children along before it's drawn
        // (ADR-0125).
        engine_core::place_children(&mut sim.world)
            .map_err(|e| CliError::from_system_error("hierarchy", tick, &e))?;
    }
    Ok(())
}
