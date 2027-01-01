//! [`Game`]: the one value that parameterizes every `engine_cli` operation,
//! the clap CLI ([`crate::cli`]), and `engine-mcp`'s tool set over a
//! particular component/system registry (see ADR-0029). The stock `engine`
//! and `engine-mcp` binaries use [`Game::engine`]; a game binary builds its
//! own from `engine_cli::registry`'s base registries plus its own
//! registrations, then hands it to [`crate::cli::main`] — and gets
//! `run`/`test`/`inspect`/`replay`/`render`/`mix`/`import`/`play`/`package` (plus
//! `mcp`, if it wires one in with [`Game::with_mcp`]) over that registry
//! without re-implementing any of them.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use engine_scene::{ComponentRegistry, SystemRegistry};

use crate::SimSource;

/// A game's identity, registries, and CLI defaults. Cheap to clone: the
/// registries are built on demand by plain `fn` pointers (the same
/// "construct a fresh registry per build" shape `registry::components()`
/// already had), so a `Game` is `Send + Sync` and can sit inside an MCP
/// server without any locking.
#[derive(Clone, Debug)]
pub struct Game {
    /// Binary name, used for `--help`/usage text and MCP server
    /// instructions.
    pub name: &'static str,
    /// One-line description for `--help`.
    pub about: &'static str,
    /// Builds the component registry scene files are loaded and dumped
    /// with. A game's is normally `registry::components()` plus its own.
    pub components: fn() -> ComponentRegistry,
    /// Builds the system registry scene files' `[[system]]` names resolve
    /// against.
    pub systems: fn() -> SystemRegistry,
    /// Used when a scene-taking command is given no scene: the positional
    /// `scene` of `run`/`render`/`mix`/`play` (and MCP's `scene` on
    /// `weft_run`/`weft_render`/`weft_mix`) becomes optional, and
    /// `test`/`inspect` default to this scene instead of the `basic`
    /// scenario. Setting it also makes a bare invocation (no subcommand, or
    /// flags only) mean `play` — what a game's own binary wants by default.
    pub default_scene: Option<PathBuf>,
    /// Default `--assets-dir` (CLI) / `assets_dir` (MCP). `"assets"` for
    /// the stock engine; a game usually points it at its own crate's store
    /// with an absolute path so it works from any working directory.
    pub assets_dir: PathBuf,
    /// Default `--width`/`--height` for `render` and `play` (and `weft_render`).
    /// `None` keeps the engine's defaults: 256×256 render, 1024×768 play.
    pub resolution: Option<(u32, u32)>,
    /// The title of `play`'s window.
    pub window_title: &'static str,
    /// Default `--detail` for `render` and `play` (and `weft_render`'s
    /// `detail`): the factor on the screen sizes levels of detail are
    /// chosen by (ADR-XXXX). The engine's is 1.
    pub detail: engine_render::Detail,
    /// Serves this game's MCP tools over stdio — the `mcp` subcommand.
    /// `engine-cli` can't depend on `engine-mcp` (the dependency runs the
    /// other way), so a game binary that depends on both passes
    /// `engine_mcp::serve_stdio` here. `None` hides the subcommand.
    pub mcp: Option<fn(&Game) -> ExitCode>,
    /// A game-authored Markdown file for players (controls, asset credits
    /// and licences) that `package` copies into the package as `NOTES.md`
    /// (ADR-0044). The default `--notes`; `None` packages without one.
    pub notes: Option<PathBuf>,
    /// What a scene's relative `Script.path`s resolve against. `None` (the
    /// default) is the working directory, as it always was; a packaged
    /// binary sets it to its package directory (ADR-0044), so its scripts
    /// load from wherever it's run.
    pub script_root: Option<PathBuf>,
}

/// Default render size when a game sets no [`Game::resolution`].
pub const DEFAULT_RENDER_SIZE: (u32, u32) = (256, 256);
/// Default `play` window size when a game sets no [`Game::resolution`].
pub const DEFAULT_PLAY_SIZE: (u32, u32) = (1024, 768);

/// `play`'s window title when a game sets no [`Game::window_title`].
pub const DEFAULT_WINDOW_TITLE: &str = "Weft";

impl Game {
    /// A game with the given registries and the engine's own defaults.
    pub fn new(
        name: &'static str,
        components: fn() -> ComponentRegistry,
        systems: fn() -> SystemRegistry,
    ) -> Self {
        Self {
            name,
            about: "",
            components,
            systems,
            default_scene: None,
            assets_dir: PathBuf::from(crate::DEFAULT_ASSETS_DIR),
            resolution: None,
            window_title: DEFAULT_WINDOW_TITLE,
            detail: engine_render::Detail::Scale(1.0),
            mcp: None,
            notes: None,
            script_root: None,
        }
    }

    /// The engine's built-in registry only — what the stock `engine` and
    /// `engine-mcp` binaries use.
    pub fn engine() -> Self {
        Self::new(
            "engine",
            crate::registry::components,
            crate::registry::systems,
        )
        .with_about("Weft engine CLI")
    }

    pub fn with_about(mut self, about: &'static str) -> Self {
        self.about = about;
        self
    }

    pub fn with_default_scene(mut self, scene: impl Into<PathBuf>) -> Self {
        self.default_scene = Some(scene.into());
        self
    }

    pub fn with_assets_dir(mut self, assets_dir: impl Into<PathBuf>) -> Self {
        self.assets_dir = assets_dir.into();
        self
    }

    pub fn with_resolution(mut self, width: u32, height: u32) -> Self {
        self.resolution = Some((width, height));
        self
    }

    /// The title of the window `play` opens.
    pub fn with_window_title(mut self, title: &'static str) -> Self {
        self.window_title = title;
        self
    }

    /// The game's default detail setting. Checked when used, like a
    /// `--detail` given on the command line.
    pub fn with_detail(mut self, detail: engine_render::Detail) -> Self {
        self.detail = detail;
        self
    }

    pub fn with_mcp(mut self, serve: fn(&Game) -> ExitCode) -> Self {
        self.mcp = Some(serve);
        self
    }

    pub fn with_notes(mut self, notes: impl Into<PathBuf>) -> Self {
        self.notes = Some(notes.into());
        self
    }

    /// Where a scene's `Script.path` actually is: `path` itself when it's
    /// absolute or there's no [`Game::script_root`], else joined onto it.
    pub fn script_file(&self, path: &Path) -> PathBuf {
        crate::script_file(self.script_root.as_deref(), path)
    }

    /// What `test`/`inspect` run when given neither a scenario nor a scene:
    /// the game's default scene if it has one, else the `basic` scenario.
    pub fn default_source(&self) -> SimSource {
        match &self.default_scene {
            Some(scene) => SimSource::Scene(scene.clone()),
            None => SimSource::Scenario("basic".to_string()),
        }
    }

    pub fn render_size(&self) -> (u32, u32) {
        self.resolution.unwrap_or(DEFAULT_RENDER_SIZE)
    }

    pub fn play_size(&self) -> (u32, u32) {
        self.resolution.unwrap_or(DEFAULT_PLAY_SIZE)
    }
}
