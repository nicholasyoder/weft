//! `engine run --watch`: reruns a scene (and any Lua scripts and prefab
//! files it references) from scratch whenever the scene file, a script, or
//! a prefab file changes, without
//! restarting the process. See ADR-0006 for why this is one rebuild-and-
//! rerun mechanism rather than a cheaper in-place patch, and why it reruns
//! the existing `--ticks` budget rather than pacing to wall-clock time.
//!
//! Every run watches the files it reached, a failed one too (ADR-0081): a
//! scene broken at startup is reported and watched rather than ending the
//! process, and a failed reload watches the libraries and scripts it got to,
//! the broken one and any not written yet included, so fixing or creating
//! one reruns.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use notify::RecursiveMode;
use notify_debouncer_mini::{new_debouncer, DebouncedEventKind};

use crate::commands::{writeln_stdout, OutputFormat};
use crate::diagnostics::{catch_panic, CliError};
use crate::ops::{ResolvedRun, Response, RunRequest};

const DEBOUNCE: Duration = Duration::from_millis(200);

pub fn run(game: &crate::Game, request: RunRequest, format: OutputFormat) -> ExitCode {
    // A bad argument (`--ticks 0`) isn't an edit away from working: it
    // ends the process, as it does without `--watch`.
    let run = match request.resolve(game) {
        Ok(run) => run,
        Err(e) => {
            e.print(format.is_json());
            return ExitCode::FAILURE;
        }
    };
    let scene_dir = watch_dir(run.root());

    let Some(mut watch_paths) = build_run_and_print(game, &run, format, "run") else {
        return ExitCode::SUCCESS;
    };

    // Created once and kept alive for the whole `watch` session — never
    // dropped/recreated per iteration. Dropping it around each rerun (the
    // previous design) meant an edit landing during a rerun was simply
    // never observed, and the window for that grows with `--ticks`. Kept
    // alive, the same edit just queues in `rx` and is picked up on the
    // very next `recv()` once the rerun finishes.
    let (tx, rx) = std::sync::mpsc::channel();
    let mut debouncer = match new_debouncer(DEBOUNCE, tx) {
        Ok(d) => d,
        Err(e) => {
            CliError::new("WATCH_INIT_ERROR", e.to_string()).print(format.is_json());
            return ExitCode::FAILURE;
        }
    };
    // Directories already registered with `debouncer` — a scene edit can
    // introduce a script in a directory not seen before, so this only ever
    // grows; a directory for a since-removed script path is left watched
    // too (harmless — `notify` per-directory watches are cheap and this
    // never needs fewer than it already has).
    let mut watched_dirs: HashSet<PathBuf> = HashSet::new();

    loop {
        for dir in watch_dirs(&watch_paths) {
            if watched_dirs.contains(&dir) {
                continue;
            }
            match debouncer.watcher().watch(&dir, RecursiveMode::NonRecursive) {
                Ok(()) => {
                    watched_dirs.insert(dir);
                }
                // A library or script in a directory that doesn't exist
                // yet can't be watched; it's tried again after the next
                // rerun. The scene's own directory must be watchable, or
                // nothing would ever rerun.
                Err(e) if dir == scene_dir || dir.exists() => {
                    CliError::new(
                        "WATCH_INIT_ERROR",
                        format!("failed to watch '{}': {e}", dir.display()),
                    )
                    .print(format.is_json());
                    return ExitCode::FAILURE;
                }
                Err(_) => {}
            }
        }

        let keys: HashSet<PathBuf> = watch_paths.iter().map(|p| watch_key(p)).collect();

        // Signals that the watcher is armed and edits from here on will be
        // observed — without this, a caller (or a test) editing a file
        // immediately after the "run"/"reload" line races the `watch()`
        // calls above and can miss the very next edit.
        if !print_watching_event(format, &keys) {
            return ExitCode::SUCCESS;
        }

        let changed = loop {
            match rx.recv() {
                Ok(Ok(events)) => {
                    let hit = events.iter().any(|e| {
                        e.kind == DebouncedEventKind::Any && keys.contains(&watch_key(&e.path))
                    });
                    if hit {
                        break true;
                    }
                }
                Ok(Err(_)) => continue,
                Err(_) => break false,
            }
        };
        if !changed {
            // The watch channel disconnected (debouncer thread gone) rather
            // than a real file change — nothing more to watch for.
            return ExitCode::SUCCESS;
        }

        // A failed reload is reported (see build_run_and_print) but never
        // ends the loop: it watches what it reached and waits for the edit
        // that fixes it.
        let Some(next) = build_run_and_print(game, &run, format, "reload") else {
            return ExitCode::SUCCESS;
        };
        watch_paths = next;
    }
}

/// Builds+runs the scene once, prints a `{"event": event_name, ...}` line
/// (success or structured error), and returns the paths to watch: the
/// scene file plus every script and prefab file the run reached, whether
/// it succeeded or not. Returns `None` if stdout closed (`BrokenPipe`).
fn build_run_and_print(
    game: &crate::Game,
    run: &ResolvedRun,
    format: OutputFormat,
    event_name: &str,
) -> Option<Vec<PathBuf>> {
    let mut reached = Vec::new();
    // A panic is one more failed run: report it and keep watching.
    let result = catch_panic(|| game.run_resolved(run.clone(), &mut reached));
    reached.push(run.root().to_path_buf());
    let line = match result.and_then(|result| result) {
        Ok(response) => {
            if format.is_json() {
                let mut json = response.into_json();
                json["event"] = event_name.into();
                json.to_string()
            } else {
                format!(
                    "[{event_name}] ran '{}' for {} ticks at seed {}",
                    response.scene.display(),
                    response.ticks,
                    response.seed
                )
            }
        }
        Err(e) => {
            if format.is_json() {
                serde_json::json!({
                    "event": event_name,
                    "status": "error",
                    "code": e.code,
                    "message": e.message,
                    "context": e.context,
                })
                .to_string()
            } else {
                format!("[{event_name}] error[{}]: {}", e.code, e.message)
            }
        }
    };
    writeln_stdout(&line).then_some(reached)
}

fn print_watching_event(format: OutputFormat, paths: &HashSet<PathBuf>) -> bool {
    let line = if format.is_json() {
        serde_json::json!({
            "event": "watching",
            "paths": paths.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
        })
        .to_string()
    } else {
        format!("[watching] {} path(s)", paths.len())
    };
    writeln_stdout(&line)
}

/// The deduplicated set of directories to watch (non-recursively) so that
/// editor save patterns which replace the inode (temp-file + rename) still
/// trigger an event — watching the file itself would miss those.
fn watch_dirs(paths: &[PathBuf]) -> HashSet<PathBuf> {
    paths.iter().map(|p| watch_dir(p)).collect()
}

fn watch_dir(path: &Path) -> PathBuf {
    match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir.to_path_buf(),
        _ => PathBuf::from("."),
    }
}

/// What a watched path and an event's path are compared by: the canonical
/// path, or for a file that doesn't exist (not written yet, or just
/// deleted) its canonical directory joined with its name.
fn watch_key(path: &Path) -> PathBuf {
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return canonical;
    }
    match (std::fs::canonicalize(watch_dir(path)), path.file_name()) {
        (Ok(dir), Some(name)) => dir.join(name),
        _ => path.to_path_buf(),
    }
}
