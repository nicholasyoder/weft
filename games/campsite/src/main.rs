//! `campsite [scene] [--max-ticks N]` plays the game in a window.
//! `campsite render --to out.png [scene] [--ticks N] [--width W] [--height H]`
//! renders one frame headless.

use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let render = args.first().is_some_and(|a| a == "render");
    if render {
        args.remove(0);
    }

    let mut scene = None;
    let mut max_ticks = None;
    let mut to = None;
    let mut ticks = 60u64;
    let mut width = 1280u32;
    let mut height = 720u32;
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        let mut value = |name: &str| it.next().unwrap_or_else(|| panic!("{name} needs a value"));
        match arg.as_str() {
            "--max-ticks" => max_ticks = value("--max-ticks").parse().ok(),
            "--to" => to = Some(PathBuf::from(value("--to"))),
            "--ticks" => ticks = value("--ticks").parse().expect("--ticks: integer"),
            "--width" => width = value("--width").parse().expect("--width: integer"),
            "--height" => height = value("--height").parse().expect("--height: integer"),
            other => scene = Some(PathBuf::from(other)),
        }
    }

    // Resolve paths against the caller's directory before pinning CWD to the
    // crate root (scene `Script.path`s are CWD-relative).
    let absolute = |p: PathBuf| std::path::absolute(&p).unwrap_or(p);
    let scene = scene
        .map(absolute)
        .unwrap_or_else(|| manifest_dir.join("scenes/campsite.toml"));
    let to = to.map(absolute);
    let assets_dir = manifest_dir.join("assets");
    if let Err(e) = std::env::set_current_dir(&manifest_dir) {
        eprintln!("failed to enter '{}': {e}", manifest_dir.display());
        return ExitCode::FAILURE;
    }

    let result = if render {
        let Some(to) = to else {
            eprintln!("render needs --to <file.png>");
            return ExitCode::FAILURE;
        };
        campsite::render(&scene, &assets_dir, ticks, width, height, &to)
    } else {
        campsite::play(&scene, &assets_dir, max_ticks)
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            e.print(false);
            ExitCode::FAILURE
        }
    }
}
