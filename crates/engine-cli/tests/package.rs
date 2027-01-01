//! Packaging (ADR-0044) through the real CLI: `engine package` writes a
//! directory that runs from anywhere, carrying only what its scene uses,
//! and every way it can't be built is a structured error. The packages are
//! of the (debug) test build of `engine`, so they pass `--allow-debug`; a
//! release build of a game takes seconds, not the minutes a test can spend.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use assert_cmd::Command;
use serde_json::Value;

/// `plays_sound.lua`'s and the scene's audio clip, the one asset
/// `mix_demo.toml` uses.
const CLIP: &str = "8177c945026317eac5e844ce58204a1e81037b48f8d709a5f3c4ab94cd01b917";

/// A scratch directory under the system temp dir, removed when the test
/// that made it passes (a package holds a copy of the ~160 MB debug
/// binary, so leaving them behind fills `/tmp` within a few runs). A
/// failing test keeps its directory for a look.
struct Scratch(PathBuf);

impl std::ops::Deref for Scratch {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

fn scratch_dir() -> Scratch {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "engine-cli-package-test-{}-{n}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    Scratch(dir)
}

/// Runs `binary` with `args` in `cwd`; `Ok(stdout JSON)` on success,
/// `Err(stderr's error)` on failure.
fn run_in(binary: &Path, cwd: &Path, args: &[&str]) -> Result<Value, Value> {
    let output = Command::new(binary)
        .current_dir(cwd)
        .args(args)
        .output()
        .unwrap();
    if output.status.success() {
        Ok(serde_json::from_slice(&output.stdout).unwrap())
    } else {
        let stderr: Value = serde_json::from_slice(&output.stderr)
            .unwrap_or_else(|_| panic!("{}", String::from_utf8_lossy(&output.stderr)));
        Err(stderr["error"].clone())
    }
}

/// `engine package <args> --format json`, from the crate directory (where
/// the fixtures' script paths resolve).
fn package(args: &[&str]) -> Result<Value, Value> {
    let mut all = vec!["package"];
    all.extend_from_slice(args);
    all.extend_from_slice(&["--format", "json"]);
    run_in(
        Path::new(env!("CARGO_BIN_EXE_engine")),
        Path::new(env!("CARGO_MANIFEST_DIR")),
        &all,
    )
}

fn package_mix_demo(out: &Path) -> Value {
    package(&[
        "tests/fixtures/scenes/mix_demo.toml",
        "--out",
        out.to_str().unwrap(),
        "--assets-dir",
        "tests/fixtures/assets",
        "--allow-debug",
    ])
    .unwrap()
}

fn files_under(dir: &Path) -> Vec<String> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                let rel = path.strip_prefix(root).unwrap();
                out.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out.sort();
    out
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let path = entry.unwrap().path();
        let dest = to.join(path.file_name().unwrap());
        if path.is_dir() {
            copy_dir(&path, &dest);
        } else {
            std::fs::copy(&path, &dest).unwrap();
        }
    }
}

#[test]
fn a_package_holds_exactly_what_its_scene_uses() {
    let dir = scratch_dir();
    let out = dir.join("pkg");
    let report = package_mix_demo(&out);

    assert_eq!(report["status"], "ok");
    assert_eq!(report["game"], "engine");
    assert_eq!(report["binary"], "engine");
    assert_eq!(report["scene"], "scenes/mix_demo.toml");
    assert_eq!(
        report["scripts"],
        serde_json::json!(["tests/fixtures/scripts/plays_sound.lua"])
    );
    // The one clip, named by both the scene and the script, once; the
    // fixture store's other assets stay behind.
    assert_eq!(report["assets"], serde_json::json!([CLIP]));
    assert_eq!(
        files_under(&out),
        vec![
            "README.md".to_string(),
            format!("assets/81/{CLIP}"),
            "engine".to_string(),
            "scenes/mix_demo.toml".to_string(),
            "tests/fixtures/scripts/plays_sound.lua".to_string(),
            "weft-package.toml".to_string(),
        ]
    );
    let manifest = std::fs::read_to_string(out.join("weft-package.toml")).unwrap();
    assert!(
        manifest.contains("scene = \"scenes/mix_demo.toml\""),
        "{manifest}"
    );
    assert!(manifest.contains("assets_dir = \"assets\""), "{manifest}");
    let readme = std::fs::read_to_string(out.join("README.md")).unwrap();
    assert!(readme.contains("./engine render --to shot.png"), "{readme}");
    assert!(!dir.join("pkg.partial").exists());
}

/// The point of a package: moved somewhere else and run from an unrelated
/// working directory, it finds its scene, script, and assets, and behaves
/// exactly as the source scene does.
#[test]
fn a_moved_package_runs_from_any_working_directory() {
    let dir = scratch_dir();
    package_mix_demo(&dir.join("pkg"));
    let moved = dir.join("somewhere/else/game");
    copy_dir(&dir.join("pkg"), &moved);
    std::fs::remove_dir_all(dir.join("pkg")).unwrap();
    let cwd = dir.join("cwd");
    std::fs::create_dir_all(&cwd).unwrap();
    let binary = moved.join("engine");

    // No scene argument: the package's scene is the default, and `test`
    // runs it (its script included) rather than the `basic` scenario.
    let tested = run_in(&binary, &cwd, &["test", "--format", "json"]).unwrap();
    assert_eq!(tested["status"], "pass");
    assert_eq!(
        tested["source"],
        moved.join("scenes/mix_demo.toml").display().to_string()
    );

    let from_repo = Command::cargo_bin("engine")
        .unwrap()
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args([
            "inspect",
            "--scene",
            "tests/fixtures/scenes/mix_demo.toml",
            "--assets-dir",
            "tests/fixtures/assets",
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    let from_repo: Value = serde_json::from_slice(&from_repo.stdout).unwrap();
    assert_eq!(
        run_in(&binary, &cwd, &["inspect", "--format", "json"]).unwrap(),
        from_repo
    );

    // The script's one-shot needs the packaged clip: the mix is the
    // source scene's, sample for sample.
    run_in(
        &binary,
        &cwd,
        &[
            "mix", "--to", "pkg.wav", "--ticks", "20", "--format", "json",
        ],
    )
    .unwrap();
    Command::cargo_bin("engine")
        .unwrap()
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args([
            "mix",
            "tests/fixtures/scenes/mix_demo.toml",
            "--assets-dir",
            "tests/fixtures/assets",
            "--to",
            dir.join("repo.wav").to_str().unwrap(),
            "--ticks",
            "20",
        ])
        .assert()
        .success();
    assert_eq!(
        std::fs::read(cwd.join("pkg.wav")).unwrap(),
        std::fs::read(dir.join("repo.wav")).unwrap()
    );
}

/// A textured scene renders from a moved package byte-for-byte as it does
/// from the source tree.
#[test]
fn a_moved_package_renders_the_same_frame() {
    let dir = scratch_dir();
    let report = package(&[
        "tests/fixtures/scenes/render_occlusion.toml",
        "--out",
        dir.join("pkg").to_str().unwrap(),
        "--assets-dir",
        "tests/fixtures/assets",
        "--allow-debug",
    ])
    .unwrap();
    assert_eq!(
        report["assets"],
        serde_json::json!(["141bed939cb5908b5578c421da3f0efcc370123c3c6e339c3ec827e0373d8f1c"])
    );
    let moved = dir.join("moved");
    copy_dir(&dir.join("pkg"), &moved);
    std::fs::remove_dir_all(dir.join("pkg")).unwrap();

    run_in(
        &moved.join("engine"),
        &dir,
        &[
            "render", "--to", "pkg.png", "--width", "96", "--height", "64", "--format", "json",
        ],
    )
    .unwrap();
    Command::cargo_bin("engine")
        .unwrap()
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args([
            "render",
            "tests/fixtures/scenes/render_occlusion.toml",
            "--assets-dir",
            "tests/fixtures/assets",
            "--to",
            dir.join("repo.png").to_str().unwrap(),
            "--width",
            "96",
            "--height",
            "64",
        ])
        .assert()
        .success();
    assert_eq!(
        std::fs::read(dir.join("pkg.png")).unwrap(),
        std::fs::read(dir.join("repo.png")).unwrap()
    );
}

/// Prefab libraries keep their place relative to the scene, and notes come
/// along as NOTES.md, linked from the README.
#[test]
fn prefab_files_and_notes_are_carried() {
    let dir = scratch_dir();
    std::fs::create_dir_all(dir.join("src/lib")).unwrap();
    std::fs::write(
        dir.join("src/lib/props.toml"),
        "[prefab.cube.components]\nTransform = {}\nMaterial = { color = [1.0, 1.0, 1.0] }\n[prefab.cube.components.MeshRef]\nmesh = \"cube\"\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("src/main.toml"),
        "prefab_files = [\"lib/props.toml\"]\n\n[[entity]]\nname = \"a\"\nprefab = \"cube\"\n",
    )
    .unwrap();
    std::fs::write(dir.join("notes.md"), "# Controls\n").unwrap();
    let out = dir.join("pkg");
    let report = package(&[
        dir.join("src/main.toml").to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
        "--notes",
        dir.join("notes.md").to_str().unwrap(),
        "--allow-debug",
    ])
    .unwrap();
    assert_eq!(
        report["prefab_files"],
        serde_json::json!(["scenes/lib/props.toml"])
    );
    assert_eq!(report["notes"], "NOTES.md");
    assert_eq!(report["assets"], serde_json::json!([]));
    assert!(files_under(&out).contains(&"scenes/lib/props.toml".to_string()));
    assert_eq!(
        std::fs::read_to_string(out.join("NOTES.md")).unwrap(),
        "# Controls\n"
    );
    assert!(std::fs::read_to_string(out.join("README.md"))
        .unwrap()
        .contains("(NOTES.md)"));

    let dumped = run_in(&out.join("engine"), &dir, &["inspect", "--format", "json"]).unwrap();
    assert_eq!(dumped["entities"][0]["components"]["SceneName"], "a");
}

/// Libraries included by other libraries (ADR-0056) are carried too, at
/// their place relative to the scene, once each, and the packaged binary
/// expands the nested prefabs the same way.
#[test]
fn transitively_included_libraries_are_carried() {
    let dir = scratch_dir();
    std::fs::create_dir_all(dir.join("src/lib")).unwrap();
    std::fs::create_dir_all(dir.join("src/shared")).unwrap();
    std::fs::write(
        dir.join("src/shared/modules.toml"),
        "[prefab.cube.components]\nTransform = {}\nMaterial = { color = [1.0, 1.0, 1.0] }\n[prefab.cube.components.MeshRef]\nmesh = \"cube\"\n",
    )
    .unwrap();
    // `../shared` from the library, which is still inside the scene's
    // directory once resolved.
    std::fs::write(
        dir.join("src/lib/walls.toml"),
        "prefab_files = [\"../shared/modules.toml\"]\n\n\
         [[prefab.wall.part]]\nname = \"left\"\nprefab = \"cube\"\n\
         [[prefab.wall.part]]\nname = \"right\"\nprefab = \"cube\"\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("src/main.toml"),
        "prefab_files = [\"lib/walls.toml\", \"shared/modules.toml\"]\n\n\
         [[entity]]\nname = \"w\"\nprefab = \"wall\"\n",
    )
    .unwrap();
    let out = dir.join("pkg");
    let report = package(&[
        dir.join("src/main.toml").to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
        "--allow-debug",
    ])
    .unwrap();
    assert_eq!(
        report["prefab_files"],
        serde_json::json!(["scenes/lib/walls.toml", "scenes/shared/modules.toml"])
    );
    let files = files_under(&out);
    assert!(files.contains(&"scenes/shared/modules.toml".to_string()));

    let dumped = run_in(&out.join("engine"), &dir, &["inspect", "--format", "json"]).unwrap();
    let names: Vec<&str> = dumped["entities"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["components"]["SceneName"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["w/left", "w/right"]);
}

/// What the game may spawn later (ADR-0120) is carried though nothing of
/// it is placed: its assets, a nested prefab's too, and its scripts. A
/// prefab neither placed nor listed isn't.
#[test]
fn what_spawnable_prefabs_use_is_carried() {
    let dir = scratch_dir();
    let missing = "b".repeat(64);
    let scene = |listed: &str| {
        let text = format!(
            "spawnable = [{listed}]\n\
             [prefab.siren.components]\nAudioSource = {{ clip = \"{CLIP}\" }}\n\
             [[prefab.robot.part]]\nname = \"horn\"\nprefab = \"siren\"\n\
             [[prefab.robot.part]]\nname = \"brain\"\n\
             components.Script = {{ path = \"tests/fixtures/scripts/rise.lua\", function = \"on_tick\" }}\n\
             [prefab.ghost.components]\nAudioSource = {{ clip = \"{missing}\" }}\n"
        );
        std::fs::write(dir.join("scene.toml"), text).unwrap();
        package(&[
            dir.join("scene.toml").to_str().unwrap(),
            "--out",
            dir.join("pkg").to_str().unwrap(),
            "--assets-dir",
            "tests/fixtures/assets",
            "--allow-debug",
        ])
    };
    let report = scene("\"robot\"").unwrap();
    assert_eq!(report["assets"], serde_json::json!([CLIP]));
    assert_eq!(
        report["scripts"],
        serde_json::json!(["tests/fixtures/scripts/rise.lua"])
    );
    let nothing = scene("").unwrap();
    assert_eq!(nothing["assets"], serde_json::json!([]));
    assert_eq!(nothing["scripts"], serde_json::json!([]));
    let err = scene("\"robot\", \"ghost\"").unwrap_err();
    assert_eq!(err["code"], "PACKAGE_ASSET_MISSING");
    assert_eq!(
        err["context"]["missing"],
        serde_json::json!([
            {"hash": missing, "referenced_by": "spawnable prefab 'ghost' AudioSource"},
        ])
    );
}

/// A library included from another one is held to the same rule as one the
/// scene lists: it must sit in the scene's directory or below.
#[test]
fn an_included_library_outside_the_scene_directory_is_unportable() {
    let dir = scratch_dir();
    std::fs::create_dir_all(dir.join("scenes/lib")).unwrap();
    std::fs::write(
        dir.join("outside.toml"),
        "[prefab.cube.components]\nTransform = {}\nMaterial = { color = [1.0, 1.0, 1.0] }\n[prefab.cube.components.MeshRef]\nmesh = \"cube\"\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("scenes/lib/kit.toml"),
        "prefab_files = [\"../../outside.toml\"]\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("scenes/main.toml"),
        "prefab_files = [\"lib/kit.toml\"]\n",
    )
    .unwrap();
    let err = package(&[
        dir.join("scenes/main.toml").to_str().unwrap(),
        "--out",
        dir.join("pkg").to_str().unwrap(),
        "--allow-debug",
    ])
    .unwrap_err();
    assert_eq!(err["code"], "PACKAGE_UNPORTABLE_PATH", "{err}");
    assert_eq!(err["context"]["kind"], "prefab_file");
    assert!(err["context"]["path"]
        .as_str()
        .unwrap()
        .ends_with("outside.toml"));
    assert!(!dir.join("pkg").exists());
}

#[test]
fn every_missing_asset_is_reported_at_once() {
    let dir = scratch_dir();
    let (a, b) = ("a".repeat(64), "b".repeat(64));
    std::fs::write(
        dir.join("scene.toml"),
        format!(
            "[environment]\nmap = \"{a}\"\n\n[[entity]]\nname = \"music\"\n\
             [entity.components.AudioSource]\nclip = \"{b}\"\n"
        ),
    )
    .unwrap();
    let err = package(&[
        dir.join("scene.toml").to_str().unwrap(),
        "--out",
        dir.join("pkg").to_str().unwrap(),
        "--assets-dir",
        dir.join("store").to_str().unwrap(),
        "--allow-debug",
    ])
    .unwrap_err();
    assert_eq!(err["code"], "PACKAGE_ASSET_MISSING");
    assert_eq!(
        err["context"]["missing"],
        serde_json::json!([
            {"hash": a, "referenced_by": "[environment] map"},
            {"hash": b, "referenced_by": "entity 'music' AudioSource"},
        ])
    );
    assert!(!dir.join("pkg").exists() && !dir.join("pkg.partial").exists());
}

#[test]
fn paths_that_would_leave_the_package_fail_loudly() {
    let dir = scratch_dir();
    std::fs::create_dir_all(dir.join("scenes")).unwrap();
    std::fs::write(
        dir.join("props.toml"),
        "[prefab.cube.components]\nTransform = {}\nMaterial = { color = [1.0, 1.0, 1.0] }\n[prefab.cube.components.MeshRef]\nmesh = \"cube\"\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("scenes/up.toml"),
        "prefab_files = [\"../props.toml\"]\n",
    )
    .unwrap();
    let script = dir.join("s.lua");
    std::fs::write(&script, "function f() end\n").unwrap();
    std::fs::write(
        dir.join("scenes/abs.toml"),
        format!(
            "[[entity]]\nname = \"s\"\n[entity.components.Script]\npath = \"{}\"\nfunction = \"f\"\n",
            script.display()
        ),
    )
    .unwrap();

    for (scene, kind) in [("up.toml", "prefab_file"), ("abs.toml", "script")] {
        let err = package(&[
            dir.join("scenes").join(scene).to_str().unwrap(),
            "--out",
            dir.join("pkg").to_str().unwrap(),
            "--allow-debug",
        ])
        .unwrap_err();
        assert_eq!(err["code"], "PACKAGE_UNPORTABLE_PATH", "{scene}");
        assert_eq!(err["context"]["kind"], kind, "{scene}");
    }
}

/// `--out` replaces an earlier package or fills an empty directory, but
/// never deletes anything else.
#[test]
fn out_replaces_only_an_earlier_package() {
    let dir = scratch_dir();
    let out = dir.join("pkg");
    package_mix_demo(&out);
    std::fs::write(out.join("stale.txt"), "left over").unwrap();
    package_mix_demo(&out);
    assert!(!out.join("stale.txt").exists());

    let precious = dir.join("precious");
    std::fs::create_dir_all(&precious).unwrap();
    std::fs::write(precious.join("keep.txt"), "mine").unwrap();
    let err = package(&[
        "tests/fixtures/scenes/mix_demo.toml",
        "--out",
        precious.to_str().unwrap(),
        "--assets-dir",
        "tests/fixtures/assets",
        "--allow-debug",
    ])
    .unwrap_err();
    assert_eq!(err["code"], "PACKAGE_OUT_UNUSABLE");
    assert_eq!(
        std::fs::read_to_string(precious.join("keep.txt")).unwrap(),
        "mine"
    );
}

#[test]
fn a_debug_build_needs_allow_debug() {
    if !cfg!(debug_assertions) {
        return; // the test binary under test is a release build
    }
    let dir = scratch_dir();
    let err = package(&[
        "tests/fixtures/scenes/mix_demo.toml",
        "--out",
        dir.join("pkg").to_str().unwrap(),
        "--assets-dir",
        "tests/fixtures/assets",
    ])
    .unwrap_err();
    assert_eq!(err["code"], "PACKAGE_DEBUG_BUILD");
    assert!(!dir.join("pkg").exists());
}

/// A manifest next to the binary that it can't use stops every command
/// with a structured error, rather than quietly falling back to the paths
/// it was built with.
#[test]
fn a_broken_manifest_is_a_structured_error() {
    let dir = scratch_dir();
    let out = dir.join("pkg");
    package_mix_demo(&out);
    let manifest = out.join("weft-package.toml");

    let text = std::fs::read_to_string(&manifest).unwrap();
    for broken in [
        "not toml at all [".to_string(),
        text.replace("game = \"engine\"", "game = \"campsite\""),
        text.replace("format = 1", "format = 99"),
        text.replace("assets_dir = \"assets\"", "assets_dir = \"../assets\""),
    ] {
        std::fs::write(&manifest, &broken).unwrap();
        let err = run_in(&out.join("engine"), &dir, &["inspect", "--format", "json"]).unwrap_err();
        assert_eq!(err["code"], "PACKAGE_MANIFEST_INVALID", "{broken}");
    }
}
