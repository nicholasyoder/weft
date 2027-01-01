//! The clap CLI every Weft binary shares: the stock `engine` binary is
//! `cli::main(&Game::engine())`, and a game binary is `cli::main(&its_game)`
//! — same subcommands, same flags, same output and error shapes, over that
//! game's registries (see ADR-0029). Each subcommand only parses args
//! into its operation's request and hands it to the matching
//! `commands::*::run`, which calls the `Game` operation (ADR-0007,
//! ADR-0081) and prints its response, so nothing here is a second
//! implementation of any operation, or of its checks.

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Args, CommandFactory, FromArgMatches, Parser, Subcommand};

use crate::commands::{self, OutputFormat};
use crate::diagnostics::{catch_panic, CliError};
use crate::ops::{
    CameraParam, DetailParam, ImportRequest, InspectRequest, MixRequest, RenderRequest,
    ReplayRequest, RunRequest, TestRequest, DEFAULT_FRAMES, DEFAULT_SAMPLE_RATE, DEFAULT_SEED,
    DEFAULT_TICKS,
};
use crate::Game;

#[derive(Parser)]
#[command(name = "engine", about = "Weft engine CLI")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run a scenario, scene or recording twice and verify it produces
    /// byte-identical world state.
    Test {
        #[arg(long, conflicts_with_all = ["scene", "recording"])]
        scenario: Option<String>,
        #[arg(long, conflicts_with_all = ["scenario", "recording"])]
        scene: Option<PathBuf>,
        /// A recording (ADR-0091): its source, seed, ticks and each tick's
        /// input. --seed and --ticks replace its own.
        #[arg(long, conflicts_with_all = ["scenario", "scene"])]
        recording: Option<PathBuf>,
        #[arg(long, default_value_t = DEFAULT_SEED)]
        seed: u64,
        #[arg(long, default_value_t = DEFAULT_TICKS)]
        ticks: u64,
        #[arg(long, default_value = "assets")]
        assets_dir: PathBuf,
        #[arg(long, value_enum, default_value_t = OutputFormat::Human)]
        format: OutputFormat,
    },
    /// Load a scene file, run it for N ticks, and exit. With --watch,
    /// instead reruns the same budget from scratch whenever the scene file
    /// or a referenced Lua script changes, until the process is killed.
    Run {
        /// The scene file (required without a default scene or --recording).
        scene: Option<PathBuf>,
        /// A recording (ADR-0091) to run instead of a scene: its scene,
        /// seed, ticks and each tick's held keys, mouse motion and scroll.
        /// --seed and --ticks replace its own.
        #[arg(long, conflicts_with = "scene")]
        recording: Option<PathBuf>,
        #[arg(long, default_value_t = DEFAULT_SEED)]
        seed: u64,
        #[arg(long, default_value_t = DEFAULT_TICKS)]
        ticks: u64,
        #[arg(long)]
        watch: bool,
        #[arg(long, default_value = "assets")]
        assets_dir: PathBuf,
        #[arg(long, value_enum, default_value_t = OutputFormat::Human)]
        format: OutputFormat,
    },
    /// Load a scene file, run it for N ticks, and render the final world
    /// state to a PNG, or the run itself to numbered PNGs (--every) or a
    /// video (--to x.mp4). No window or display server required.
    Render {
        /// The scene file (required without a default scene or --recording).
        scene: Option<PathBuf>,
        /// A recording (ADR-0091) to run instead of a scene: its scene,
        /// seed, ticks and each tick's held keys, mouse motion and scroll.
        /// --seed and --ticks replace its own.
        #[arg(long, conflicts_with = "scene")]
        recording: Option<PathBuf>,
        /// A .png. With --from or --every each frame is numbered
        /// (walk_00000.png and on), and an .mp4 is a video of them, at the
        /// sim's speed, made with ffmpeg.
        #[arg(long)]
        to: PathBuf,
        /// Draw a frame after this many ticks and every --every from there
        /// to --ticks, in one run. Defaults to --every.
        #[arg(long)]
        from: Option<u64>,
        /// How many ticks each frame is after the last: 2 is 30 a second.
        /// Defaults to 1 with --from or an .mp4.
        #[arg(long)]
        every: Option<u64>,
        #[arg(long, default_value = "assets")]
        assets_dir: PathBuf,
        #[arg(long, default_value_t = DEFAULT_SEED)]
        seed: u64,
        #[arg(long, default_value_t = DEFAULT_TICKS)]
        ticks: u64,
        #[arg(long, default_value_t = 256)]
        width: u32,
        #[arg(long, default_value_t = 256)]
        height: u32,
        /// Render this many frames of the final world on one context and
        /// report their median times in `stats.timing` (the image is the
        /// last frame's): the first frame uploads every asset.
        #[arg(long, default_value_t = DEFAULT_FRAMES)]
        frames: u32,
        /// Time each frame as if the camera had moved: every view is
        /// culled and every shadow view drawn again.
        #[arg(long)]
        moving: bool,
        /// Don't time the passes on the GPU (timestamp queries): every
        /// GPU value is null.
        #[arg(long)]
        no_gpu_times: bool,
        /// Scale every screen size levels of detail are chosen by: above 1
        /// finer levels draw further out, below 1 coarser ones nearer.
        /// `resolution` is the image's height over 1,080.
        #[arg(long, default_value = "1")]
        detail: String,
        /// Render from another viewpoint without editing the scene (ADR-0093):
        /// a `Camera` entity's name, `[entity:]px,py,pz@tx,ty,tz[@fov]`, or
        /// a JSON object `{"position":[...],"target":[...]}`.
        #[arg(long, allow_hyphen_values = true)]
        camera: Option<String>,
        #[arg(long, value_enum, default_value_t = OutputFormat::Human)]
        format: OutputFormat,
    },
    /// Open a window and run a scene live: a real-time, keyboard-driven
    /// loop rather than a fixed batch of ticks. CLI-only — no MCP tool,
    /// same posture as `--watch` (see AGENTS.md).
    Play {
        scene: PathBuf,
        #[arg(long, default_value_t = DEFAULT_SEED)]
        seed: u64,
        #[arg(long, default_value = "assets")]
        assets_dir: PathBuf,
        #[arg(long, default_value_t = 1024)]
        width: u32,
        #[arg(long, default_value_t = 768)]
        height: u32,
        /// Auto-exit after this many sim ticks — the non-interactive
        /// escape hatch that makes `play` testable without a human at the
        /// keyboard.
        #[arg(long)]
        max_ticks: Option<u64>,
        /// Print a frame-time line to stderr every second: the frame rate,
        /// and CPU and GPU milliseconds per step and pass.
        #[arg(long)]
        frame_times: bool,
        /// Don't time the passes on the GPU (see `render --no-gpu-times`).
        #[arg(long)]
        no_gpu_times: bool,
        /// The levels of detail's scale (see `render --detail`).
        #[arg(long, default_value = "1")]
        detail: String,
        #[arg(long, value_enum, default_value_t = OutputFormat::Human)]
        format: OutputFormat,
    },
    /// Load a scene file, run it for N ticks, and write the resulting audio
    /// mixdown to a WAV file. No real audio device required — audio's
    /// equivalent of `render` (see ADR-0016).
    Mix {
        /// The scene file (required without a default scene or --recording).
        scene: Option<PathBuf>,
        /// A recording (ADR-0091) to run instead of a scene: its scene,
        /// seed, ticks and each tick's held keys, mouse motion and scroll.
        /// --seed and --ticks replace its own.
        #[arg(long, conflicts_with = "scene")]
        recording: Option<PathBuf>,
        #[arg(long)]
        to: PathBuf,
        #[arg(long, default_value = "assets")]
        assets_dir: PathBuf,
        #[arg(long, default_value_t = DEFAULT_SEED)]
        seed: u64,
        #[arg(long, default_value_t = DEFAULT_TICKS)]
        ticks: u64,
        #[arg(long, default_value_t = DEFAULT_SAMPLE_RATE)]
        sample_rate: u32,
        #[arg(long, value_enum, default_value_t = OutputFormat::Human)]
        format: OutputFormat,
    },
    /// Convert a glTF file, a loose image file, an HDR environment map
    /// (.hdr/.exr), a font, or an audio file into the content-addressed
    /// asset store, emitting a scene-text-file
    /// fragment ready to paste in. A glTF's parts are named after their
    /// nodes (ADR-0057).
    Import {
        input: PathBuf,
        #[arg(long, default_value = "assets")]
        assets_dir: PathBuf,
        #[arg(long)]
        out: Option<PathBuf>,
        /// glTF only: emit one `[prefab.<NAME>]` with a part per glTF part,
        /// instead of one `[[entity]]` each. Same meshes and hashes.
        #[arg(long, value_name = "NAME")]
        prefab: Option<String>,
        /// glTF only: emit a kit, one `[prefab.<node>]` per mesh node, each
        /// mesh in its node's own space (at its own origin).
        #[arg(long)]
        kit: bool,
        /// glTF only: generate levels of detail for every part (ADR-0068,
        /// ADR-0102), and an impostor for each unskinned group of 20,000
        /// triangles or more (ADR-0069), written into each part's
        /// `MeshRef.lod`.
        #[arg(long)]
        lod: bool,
        /// Import a grayscale image (a 16-bit PNG, say) as a terrain's
        /// heightmap (ADR-0070), not a texture; the fragment is a terrain.
        #[arg(long)]
        heightmap: bool,
        /// glTF only: keep the skeleton and clips of an earlier import, in
        /// the asset store at DIR, where this one's are the same within
        /// the stored precision, so their hashes don't change (ADR-0097).
        #[arg(long, value_name = "DIR")]
        like: Option<PathBuf>,
        /// glTF or image only: the most texels a stored texture may have on
        /// its longest side; a larger one is averaged down (ADR-0103).
        /// Unset, each keeps its own size.
        #[arg(long, value_name = "TEXELS")]
        max_texture_size: Option<u32>,
        /// glTF or image only: store textures BC7-compressed with their
        /// mips, a quarter of the GPU memory (ADR-0106).
        #[arg(long)]
        compress_textures: bool,
        /// Image only, with `--max-texture-size` or `--compress-textures`:
        /// what it holds. Color when not given.
        #[arg(long, value_enum, value_name = "USE")]
        texture_use: Option<crate::import::TextureUse>,
        #[arg(long, value_enum, default_value_t = OutputFormat::Human)]
        format: OutputFormat,
    },
    /// Dump a scenario's or scene's final world state as JSON.
    Inspect {
        #[command(flatten)]
        source: InspectSource,
        #[arg(long, default_value = "assets")]
        assets_dir: PathBuf,
        #[arg(long, value_enum, default_value_t = OutputFormat::Human)]
        format: OutputFormat,
    },
    /// Replay a recording file deterministically.
    Replay {
        recording: PathBuf,
        #[arg(long, default_value = "assets")]
        assets_dir: PathBuf,
        #[arg(long, value_enum, default_value_t = OutputFormat::Human)]
        format: OutputFormat,
    },
    /// Write a standalone, relocatable package of this binary and a scene:
    /// the binary, the scene and its prefab files, its scripts, the assets
    /// it references, a README, and the game's notes (ADR-0044). Copy the
    /// directory anywhere and run the binary inside it. CLI-only.
    Package {
        scene: PathBuf,
        /// The package directory to create (or an earlier package to replace).
        #[arg(long)]
        out: PathBuf,
        #[arg(long, default_value = "assets")]
        assets_dir: PathBuf,
        /// A Markdown file for players (controls, credits, licences), copied
        /// in as NOTES.md. Defaults to the game's own, if it has one.
        #[arg(long)]
        notes: Option<PathBuf>,
        /// Package a debug build anyway (tests; never for players).
        #[arg(long)]
        allow_debug: bool,
        #[arg(long, value_enum, default_value_t = OutputFormat::Human)]
        format: OutputFormat,
    },
    /// Serve this game's MCP tools (weft_run, weft_test, ...) over stdio,
    /// with the same registry as every other subcommand.
    Mcp,
}

#[derive(Args)]
#[group(required = false, multiple = true)]
struct InspectSource {
    #[arg(long, conflicts_with_all = ["recording", "scene"])]
    scenario: Option<String>,
    #[arg(long, default_value_t = DEFAULT_SEED)]
    seed: u64,
    #[arg(long, default_value_t = DEFAULT_TICKS)]
    ticks: u64,
    #[arg(long, conflicts_with_all = ["scenario", "scene"])]
    recording: Option<PathBuf>,
    #[arg(long, conflicts_with_all = ["scenario", "recording"])]
    scene: Option<PathBuf>,
}

/// Parses the process's own arguments and runs the chosen subcommand for
/// `game`. A game binary's whole `main` can be `engine_cli::cli::main(&game)`.
pub fn main(game: &Game) -> ExitCode {
    run_from(game, std::env::args_os())
}

/// Like [`main`], but with explicit arguments (the first is the binary
/// name, as with `std::env::args_os`). Malformed arguments are an
/// `INVALID_ARGS` error (JSON under `--format json`) with status 2;
/// `--help` and `--version` print as clap prints them.
pub fn run_from<I, T>(game: &Game, args: I) -> ExitCode
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let mut args: Vec<OsString> = args.into_iter().map(Into::into).collect();
    // A packaged binary (ADR-0044) takes its scene and assets from the
    // manifest beside it, before any default is shown or used.
    let game = &match game.clone().resolve_package() {
        Ok(game) => game,
        Err(e) => {
            e.print(wants_json(&args));
            return ExitCode::FAILURE;
        }
    };
    let command = command_for(game);
    if game.default_scene.is_some() {
        default_to_play(&command, &mut args);
    }
    let json = wants_json(&args);
    let cli = command.try_get_matches_from(args).and_then(|matches| {
        Cli::from_arg_matches(&matches).map(|cli| (cli, Given::from(&matches)))
    });
    match cli {
        Ok((cli, given)) => {
            catch_panic(|| dispatch(game, cli.command, &given)).unwrap_or_else(|e| {
                e.print(json);
                ExitCode::FAILURE
            })
        }
        Err(e) => usage_error(&e, json),
    }
}

/// Reports arguments clap rejected. `--help`/`--version` (and a bare
/// invocation that shows help) print as clap prints them; anything else is
/// an `INVALID_ARGS` error on the usual path: JSON on stderr under
/// `--format json`, else the `error[INVALID_ARGS]:` line followed by clap's
/// tips and usage. Exits with clap's status (2 for a usage error).
fn usage_error(e: &clap::Error, json: bool) -> ExitCode {
    use clap::error::{ContextKind, ContextValue, ErrorKind};
    if matches!(
        e.kind(),
        ErrorKind::DisplayHelp
            | ErrorKind::DisplayVersion
            | ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
    ) {
        return match e.print() {
            Ok(()) => ExitCode::from(u8::try_from(e.exit_code()).unwrap_or(0)),
            Err(err) if err.kind() == std::io::ErrorKind::BrokenPipe => ExitCode::SUCCESS,
            Err(err) => panic!("failed printing to stdout: {err}"),
        };
    }
    let rendered = e.render().to_string();
    let mut lines = rendered.lines();
    let first = lines.next().unwrap_or_default();
    let message = first.strip_prefix("error: ").unwrap_or(first).to_string();
    let argument = match e.get(ContextKind::InvalidArg) {
        Some(ContextValue::String(arg)) => Some(arg.as_str()),
        Some(ContextValue::Strings(args)) => args.first().map(String::as_str),
        _ => None,
    };
    CliError::invalid_args(&snake_case(&format!("{:?}", e.kind())), argument, message).print(json);
    if !json {
        let rest: Vec<&str> = lines.collect();
        commands::writeln_stderr(&rest.join("\n"));
    }
    ExitCode::from(u8::try_from(e.exit_code()).unwrap_or(2))
}

/// `UnknownArgument` -> `unknown_argument`.
fn snake_case(name: &str) -> String {
    let mut out = String::new();
    for (i, c) in name.chars().enumerate() {
        if c.is_ascii_uppercase() {
            if i > 0 {
                out.push('_');
            }
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

/// Whether the arguments ask for `--format json`, for an error raised
/// before they're parsed.
fn wants_json(args: &[OsString]) -> bool {
    args.windows(2)
        .any(|w| w[0] == "--format" && w[1] == "json")
        || args.iter().any(|a| a == "--format=json")
}

/// Inserts `play` when a game with a default scene is invoked without a
/// subcommand (`campsite`, `campsite --max-ticks 30`, `campsite my.toml`),
/// so a game binary's bare invocation keeps meaning "play the game".
fn default_to_play(command: &clap::Command, args: &mut Vec<OsString>) {
    let first = args.get(1).and_then(|a| a.to_str());
    let is_subcommand_or_meta = first.is_some_and(|a| {
        matches!(a, "help" | "-h" | "--help" | "-V" | "--version")
            || command.get_subcommands().any(|s| s.get_name() == a)
    });
    if !is_subcommand_or_meta {
        args.insert(1.min(args.len()), OsString::from("play"));
    }
}

/// `Cli`'s clap command with `game`'s name and defaults applied: its
/// assets dir, its default scene (which makes the positional `scene`
/// optional), its resolution and detail, and `mcp` hidden when the game has no MCP
/// server wired in.
fn command_for(game: &Game) -> clap::Command {
    let mut command = Cli::command().name(game.name).bin_name(game.name);
    if !game.about.is_empty() {
        command = command.about(game.about);
    }

    let assets_dir = leak(game.assets_dir.display().to_string());
    let scene = game
        .default_scene
        .as_ref()
        .map(|s| leak(s.display().to_string()));
    let (render_w, render_h) = game.render_size();
    let (play_w, play_h) = game.play_size();
    let detail = leak(game.detail.to_string());

    for name in [
        "test", "run", "render", "play", "mix", "import", "inspect", "replay", "package",
    ] {
        command = command.mut_subcommand(name, |mut sub| {
            sub = sub.mut_arg("assets_dir", |a| a.default_value(assets_dir));
            // Without a default, `run`, `render` and `mix` need a scene
            // or a recording (ADR-0091).
            if scene.is_none() && matches!(name, "run" | "render" | "mix") {
                sub = sub.mut_arg("scene", |a| a.required_unless_present("recording"));
            }
            if let Some(scene) = scene {
                if matches!(name, "run" | "render" | "play" | "mix" | "package") {
                    sub = sub.mut_arg("scene", |a| a.required(false).default_value(scene));
                }
            }
            let size = match name {
                "render" => Some((render_w, render_h)),
                "play" => Some((play_w, play_h)),
                _ => None,
            };
            if let Some((w, h)) = size {
                sub = sub
                    .mut_arg("width", |a| a.default_value(leak(w.to_string())))
                    .mut_arg("height", |a| a.default_value(leak(h.to_string())))
                    .mut_arg("detail", |a| a.default_value(detail));
            }
            sub
        });
    }
    if game.mcp.is_none() {
        command = command.mut_subcommand("mcp", |s| s.hide(true));
    }
    command
}

/// clap's builder wants `'static` strings for defaults; these are built
/// once per process from the `Game`, so leaking them is the simple, bounded
/// answer.
fn leak(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

/// Which of a subcommand's arguments were given on the command line, not
/// filled in from a default. A request leaves an argument the caller
/// didn't give `None` (ADR-0081), which is how a recording's own seed and
/// ticks apply when `--seed` and `--ticks` aren't given (ADR-0091), and
/// how the game's default scene doesn't conflict with `--recording`.
struct Given(Vec<String>);

impl From<&clap::ArgMatches> for Given {
    fn from(matches: &clap::ArgMatches) -> Self {
        let Some((_, sub)) = matches.subcommand() else {
            return Given(Vec::new());
        };
        Given(
            sub.ids()
                .filter(|id| {
                    sub.value_source(id.as_str()) == Some(clap::parser::ValueSource::CommandLine)
                })
                .map(|id| id.to_string())
                .collect(),
        )
    }
}

impl Given {
    /// `value`, if `id` was given on the command line.
    fn of<T>(&self, id: &str, value: T) -> Option<T> {
        self.0.iter().any(|g| g == id).then_some(value)
    }
}

fn dispatch(game: &Game, command: Command, given: &Given) -> ExitCode {
    match command {
        Command::Test {
            scenario,
            scene,
            recording,
            seed,
            ticks,
            assets_dir,
            format,
        } => commands::test::run(
            game,
            TestRequest {
                scenario,
                scene,
                recording,
                seed: given.of("seed", seed),
                ticks: given.of("ticks", ticks),
                assets_dir: Some(assets_dir),
            },
            format,
        ),
        Command::Run {
            scene,
            recording,
            seed,
            ticks,
            watch,
            assets_dir,
            format,
        } => commands::run::run(
            game,
            RunRequest {
                scene: given.of("scene", scene).flatten(),
                recording,
                seed: given.of("seed", seed),
                ticks: given.of("ticks", ticks),
                assets_dir: Some(assets_dir),
            },
            watch,
            format,
        ),
        Command::Render {
            scene,
            recording,
            to,
            from,
            every,
            assets_dir,
            seed,
            ticks,
            width,
            height,
            frames,
            moving,
            no_gpu_times,
            detail,
            camera,
            format,
        } => commands::render::run(
            game,
            RenderRequest {
                scene: given.of("scene", scene).flatten(),
                recording,
                to,
                from,
                every,
                assets_dir: Some(assets_dir),
                seed: given.of("seed", seed),
                ticks: given.of("ticks", ticks),
                width: Some(width),
                height: Some(height),
                frames: Some(frames),
                moving: Some(moving),
                gpu_times: Some(!no_gpu_times),
                detail: Some(DetailParam::parse(&detail)),
                camera: camera.map(|s| CameraParam::parse(&s)),
            },
            format,
        ),
        Command::Mix {
            scene,
            recording,
            to,
            assets_dir,
            seed,
            ticks,
            sample_rate,
            format,
        } => commands::mix::run(
            game,
            MixRequest {
                scene: given.of("scene", scene).flatten(),
                recording,
                to,
                assets_dir: Some(assets_dir),
                seed: given.of("seed", seed),
                ticks: given.of("ticks", ticks),
                sample_rate: Some(sample_rate),
            },
            format,
        ),
        Command::Play {
            scene,
            seed,
            assets_dir,
            width,
            height,
            max_ticks,
            frame_times,
            no_gpu_times,
            detail,
            format,
        } => commands::play::run(
            game,
            &scene,
            seed,
            &assets_dir,
            (width, height),
            max_ticks,
            (frame_times, !no_gpu_times),
            &DetailParam::parse(&detail),
            format,
        ),
        Command::Import {
            input,
            assets_dir,
            out,
            prefab,
            kit,
            lod,
            heightmap,
            like,
            max_texture_size,
            compress_textures,
            texture_use,
            format,
        } => commands::import::run(
            game,
            ImportRequest {
                input,
                assets_dir: Some(assets_dir),
                prefab,
                kit: Some(kit),
                lod: Some(lod),
                heightmap: Some(heightmap),
                like,
                max_texture_size,
                compress_textures: Some(compress_textures),
                texture_use,
            },
            out.as_deref(),
            format,
        ),
        Command::Inspect {
            source,
            assets_dir,
            format,
        } => commands::inspect::run(
            game,
            InspectRequest {
                scenario: source.scenario,
                scene: source.scene,
                recording: source.recording,
                seed: given.of("seed", source.seed),
                ticks: given.of("ticks", source.ticks),
                assets_dir: Some(assets_dir),
            },
            format,
        ),
        Command::Replay {
            recording,
            assets_dir,
            format,
        } => commands::replay::run(
            game,
            ReplayRequest {
                recording,
                assets_dir: Some(assets_dir),
            },
            format,
        ),
        Command::Package {
            scene,
            out,
            assets_dir,
            notes,
            allow_debug,
            format,
        } => commands::package::run(
            game,
            &scene,
            &out,
            &assets_dir,
            notes.as_deref().or(game.notes.as_deref()),
            allow_debug,
            format,
        ),
        Command::Mcp => match game.mcp {
            Some(serve) => serve(game),
            None => {
                CliError::mcp_unavailable(game.name).print(false);
                ExitCode::FAILURE
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(game: &Game, args: &[&str]) -> Command {
        let command = command_for(game);
        let mut args: Vec<OsString> = args.iter().map(OsString::from).collect();
        if game.default_scene.is_some() {
            default_to_play(&command, &mut args);
        }
        let matches = command.try_get_matches_from(args).unwrap();
        Cli::from_arg_matches(&matches).unwrap().command
    }

    fn game_with_defaults() -> Game {
        Game::engine()
            .with_default_scene("/game/scenes/main.toml")
            .with_assets_dir("/game/assets")
            .with_resolution(1280, 720)
            .with_detail(crate::Detail::Scale(0.8))
    }

    #[test]
    fn engine_keeps_its_stock_defaults_and_requires_a_scene() {
        let game = Game::engine();
        match parse(&game, &["engine", "render", "s.toml", "--to", "o.png"]) {
            Command::Render {
                assets_dir,
                width,
                height,
                detail,
                ..
            } => {
                assert_eq!(assets_dir, PathBuf::from("assets"));
                assert_eq!((width, height), (256, 256));
                assert_eq!(detail, "1");
            }
            _ => panic!("expected render"),
        }
        assert!(command_for(&game)
            .try_get_matches_from(["engine", "run"])
            .is_err());
        assert!(command_for(&game).try_get_matches_from(["engine"]).is_err());
    }

    #[test]
    fn game_defaults_apply_to_scene_assets_and_resolution() {
        let game = game_with_defaults();
        match parse(&game, &["g", "render", "--to", "o.png"]) {
            Command::Render {
                scene,
                assets_dir,
                width,
                height,
                detail,
                ..
            } => {
                assert_eq!(scene, Some(PathBuf::from("/game/scenes/main.toml")));
                assert_eq!(assets_dir, PathBuf::from("/game/assets"));
                assert_eq!((width, height), (1280, 720));
                assert_eq!(detail, "0.8");
            }
            _ => panic!("expected render"),
        }
        match parse(&game, &["g", "play", "--detail", "resolution"]) {
            Command::Play { detail, .. } => assert_eq!(detail, "resolution"),
            _ => panic!("expected play"),
        }
        match parse(&game, &["g"]) {
            Command::Play { detail, .. } => assert_eq!(detail, "0.8"),
            _ => panic!("expected play"),
        }
        match parse(&game, &["g", "run", "other.toml", "--assets-dir", "a"]) {
            Command::Run {
                scene, assets_dir, ..
            } => {
                assert_eq!(scene, Some(PathBuf::from("other.toml")));
                assert_eq!(assets_dir, PathBuf::from("a"));
            }
            _ => panic!("expected run"),
        }
    }

    #[test]
    fn a_bare_game_invocation_means_play() {
        let game = game_with_defaults();
        for args in [
            &["g"][..],
            &["g", "--max-ticks", "30"][..],
            &["g", "other.toml"][..],
        ] {
            match parse(&game, args) {
                Command::Play {
                    scene, max_ticks, ..
                } => {
                    assert_eq!(max_ticks.is_some(), args.get(1) == Some(&"--max-ticks"));
                    let expected = if args.get(1) == Some(&"other.toml") {
                        "other.toml"
                    } else {
                        "/game/scenes/main.toml"
                    };
                    assert_eq!(scene, PathBuf::from(expected));
                }
                _ => panic!("{args:?} should mean play"),
            }
        }
        assert!(matches!(
            parse(&game, &["g", "inspect"]),
            Command::Inspect { .. }
        ));
    }

    /// What the command line gave, as opposed to a default: a recording's
    /// seed and ticks apply unless `--seed`/`--ticks` are given, and a
    /// game's default scene doesn't conflict with `--recording` (ADR-0091).
    #[test]
    fn only_arguments_on_the_command_line_are_given() {
        let given = |game: &Game, args: &[&str]| {
            Given::from(&command_for(game).try_get_matches_from(args).unwrap()).0
        };
        let game = game_with_defaults();
        let ids = given(
            &game,
            &["g", "render", "--recording", "r.toml", "--to", "o.png"],
        );
        assert!(!ids.contains(&"scene".to_string()), "{ids:?}");
        assert!(!ids.contains(&"seed".to_string()) && !ids.contains(&"ticks".to_string()));
        let ids = given(
            &game,
            &["g", "inspect", "--recording", "r.toml", "--ticks", "5"],
        );
        assert!(ids.contains(&"ticks".to_string()) && !ids.contains(&"seed".to_string()));
        let ids = given(
            &Game::engine(),
            &["engine", "mix", "s.toml", "--to", "o.wav"],
        );
        assert!(ids.contains(&"scene".to_string()), "{ids:?}");
        // The stock engine needs a scene or a recording, not both.
        let engine = command_for(&Game::engine());
        assert!(engine
            .clone()
            .try_get_matches_from(["engine", "run", "--recording", "r.toml"])
            .is_ok());
        assert!(engine
            .clone()
            .try_get_matches_from(["engine", "run", "s.toml", "--recording", "r.toml"])
            .is_err());
        assert!(command_for(&game)
            .try_get_matches_from(["g", "run", "s.toml", "--recording", "r.toml"])
            .is_err());
    }
}
