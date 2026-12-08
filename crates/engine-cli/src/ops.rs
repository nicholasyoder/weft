//! The operations (ADR-0007, ADR-0029): each one a `Game` method, the one
//! implementation the CLI's `commands`, `engine-mcp`'s tools and Rust
//! callers share.

use std::path::{Path, PathBuf};

use engine_core::sim::Sim;

use crate::diagnostics::{self, CliError};
use crate::sim::{step_and_dispatch, Built, SimSource};
use crate::{live, Game, DEFAULT_ASSETS_DIR};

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
