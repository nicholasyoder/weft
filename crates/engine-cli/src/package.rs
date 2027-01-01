//! Packaging (ADR-0044): `<game> package --out <dir>` writes a standalone,
//! relocatable copy of a game — its binary, its scene and prefab files, the
//! Lua scripts and the store assets the scene references, a generated
//! `README.md`, the game's `NOTES.md` (controls, credits), and a
//! `weft-package.toml` manifest. The binary finds that manifest next to
//! itself at startup ([`Game::resolve_package`]) and takes its default
//! scene, asset store, and script root from the package instead of the
//! paths it was compiled with, so the directory runs from anywhere.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::diagnostics::CliError;
use crate::{Game, SimSource};

/// The manifest file a package's binary looks for next to itself.
pub const MANIFEST_FILE: &str = "weft-package.toml";
/// The manifest format this engine writes and reads.
pub const MANIFEST_FORMAT: u32 = 1;
/// Where a package keeps its scene and prefab files.
const SCENES_DIR: &str = "scenes";
/// Where a package keeps its asset store.
const ASSETS_DIR: &str = "assets";
const README_FILE: &str = "README.md";
const NOTES_FILE: &str = "NOTES.md";

/// `weft-package.toml`: what a packaged binary reads at startup. Every path
/// is relative to the manifest's own directory.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageManifest {
    pub format: u32,
    pub game: String,
    pub engine_version: String,
    pub profile: String,
    pub scene: PathBuf,
    pub assets_dir: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<PathBuf>,
}

/// What to package, and where. `binary` is the executable to ship (the CLI
/// passes its own, `std::env::current_exe()`), and `release` whether it was
/// built with optimizations.
#[derive(Debug, Clone)]
pub struct PackageOptions<'a> {
    pub scene: &'a Path,
    pub assets_dir: &'a Path,
    pub out: &'a Path,
    pub binary: &'a Path,
    pub release: bool,
    pub allow_debug: bool,
    pub notes: Option<&'a Path>,
}

/// What `package` wrote: the JSON the CLI prints (paths inside the package
/// are relative to `out`).
#[derive(Debug, Serialize)]
pub struct PackageReport {
    pub game: String,
    pub out: String,
    pub binary: String,
    pub profile: &'static str,
    pub scene: String,
    pub prefab_files: Vec<String>,
    pub scripts: Vec<String>,
    pub assets: Vec<String>,
    pub notes: Option<String>,
    pub files: usize,
    pub bytes: u64,
}

/// One file to copy into the package: from `source` to `dest` (relative).
struct Entry {
    source: PathBuf,
    dest: PathBuf,
}

impl Game {
    /// If a [`MANIFEST_FILE`] sits next to the running executable, this
    /// game as that package describes it (see [`Game::with_package_at`]);
    /// otherwise the game unchanged. `cargo run -p <game>` has no manifest
    /// beside `target/<profile>/<game>`, so it keeps its compiled-in paths.
    pub fn resolve_package(self) -> Result<Game, CliError> {
        match std::env::current_exe() {
            Ok(exe) => match exe.parent() {
                Some(dir) => self.with_package_at(dir),
                None => Ok(self),
            },
            Err(_) => Ok(self),
        }
    }

    /// This game, with its default scene, asset store, notes, and script
    /// root taken from the package manifest in `dir`, if there is one. A
    /// manifest that's there but unusable is `PACKAGE_MANIFEST_INVALID`,
    /// never silently ignored: the binary would otherwise look for its
    /// assets where it was built.
    pub fn with_package_at(mut self, dir: &Path) -> Result<Game, CliError> {
        let path = dir.join(MANIFEST_FILE);
        if !path.is_file() {
            return Ok(self);
        }
        let invalid = |why: String| CliError::package_manifest_invalid(&path, &why);
        let text = std::fs::read_to_string(&path).map_err(|e| invalid(e.to_string()))?;
        let manifest: PackageManifest =
            toml::from_str(&text).map_err(|e| invalid(e.to_string()))?;
        if manifest.format != MANIFEST_FORMAT {
            return Err(invalid(format!(
                "format {} (this binary reads format {MANIFEST_FORMAT})",
                manifest.format
            )));
        }
        if manifest.game != self.name {
            return Err(invalid(format!(
                "it packages '{}', but this binary is '{}'",
                manifest.game, self.name
            )));
        }
        for p in [&manifest.scene, &manifest.assets_dir]
            .into_iter()
            .chain(manifest.notes.as_ref())
        {
            if !is_portable(p) {
                return Err(invalid(format!(
                    "'{}' isn't a relative path inside the package",
                    p.display()
                )));
            }
        }
        self.default_scene = Some(dir.join(&manifest.scene));
        self.assets_dir = dir.join(&manifest.assets_dir);
        self.notes = manifest.notes.map(|n| dir.join(n));
        self.script_root = Some(dir.to_path_buf());
        Ok(self)
    }

    /// Writes a standalone package of `options.scene` into `options.out`
    /// (ADR-0044). Everything is checked before anything is written: the
    /// scene loads (scripts included), every prefab file and script has a
    /// relative place in the package, and every asset hash the scene or a
    /// script names is in the store. The package is staged beside `out`,
    /// loaded once from there as a check, then moved into place, replacing
    /// an earlier package at `out` (never any other non-empty directory).
    pub fn package(&self, options: &PackageOptions) -> Result<PackageReport, CliError> {
        let PackageOptions {
            scene,
            assets_dir,
            out,
            binary,
            release,
            allow_debug,
            notes,
        } = *options;
        if !release && !allow_debug {
            return Err(CliError::package_debug_build(binary));
        }

        let built =
            SimSource::Scene(scene.to_path_buf()).build_with_scripts(self, 1, assets_dir)?;
        let mut entries = Vec::new();
        let mut reserved: BTreeSet<PathBuf> = BTreeSet::new();

        // The binary and the generated files own their top-level names.
        let binary_name = PathBuf::from(binary.file_name().ok_or_else(|| {
            CliError::package_io(
                "read",
                binary,
                &std::io::Error::other("not an executable file path"),
            )
        })?);
        for name in [
            binary_name.as_path(),
            Path::new(README_FILE),
            Path::new(NOTES_FILE),
            Path::new(MANIFEST_FILE),
            Path::new(ASSETS_DIR),
        ] {
            reserved.insert(name.to_path_buf());
        }
        entries.push(Entry {
            source: binary.to_path_buf(),
            dest: binary_name.clone(),
        });

        // The scene, and its prefab files (every library it reaches, through
        // other libraries too, ADR-0056) at the same place relative to it.
        // The loader resolves them lexically, so the scene's directory is
        // compared in the same form.
        let scene_dir = engine_scene::normalize_path(scene.parent().unwrap_or(Path::new("")));
        let scene_name = scene.file_name().map(PathBuf::from).ok_or_else(|| {
            CliError::package_io(
                "read",
                scene,
                &std::io::Error::other("not a scene file path"),
            )
        })?;
        let scene_dest = Path::new(SCENES_DIR).join(&scene_name);
        add(
            &mut entries,
            &mut reserved,
            scene.to_path_buf(),
            scene_dest.clone(),
        )?;
        let mut prefab_files = Vec::new();
        for file in &built.prefab_files {
            let relative = file
                .strip_prefix(&scene_dir)
                .ok()
                .filter(|r| is_portable(r))
                .ok_or_else(|| {
                    CliError::package_unportable_path(
                        "prefab_file",
                        file,
                        "prefab files must sit in the scene's directory or below it",
                    )
                })?;
            let dest = Path::new(SCENES_DIR).join(relative);
            if reserved.contains(&dest) {
                continue; // listed twice
            }
            prefab_files.push(slash(&dest));
            add(&mut entries, &mut reserved, file.clone(), dest)?;
        }

        // Scripts, at their own relative paths: a packaged binary resolves
        // them against the package directory (`Game::script_root`).
        let scripts = crate::sim::script_paths(&built.sim);
        let mut hashes: BTreeMap<String, String> = BTreeMap::new();
        for script in &scripts {
            let path = Path::new(script);
            if !is_portable(path) {
                return Err(CliError::package_unportable_path(
                    "script",
                    path,
                    "script paths must be relative, without '..'",
                ));
            }
            if path.components().next().is_some_and(|first| {
                reserved.contains(Path::new(first.as_os_str())) && first.as_os_str() != SCENES_DIR
            }) {
                return Err(CliError::package_path_conflict(path));
            }
            let source = self.script_file(path);
            let text = std::fs::read_to_string(&source)
                .map_err(|e| CliError::package_io("read", &source, &e))?;
            for hash in hashes_in_text(&text) {
                hashes
                    .entry(hash)
                    .or_insert_with(|| format!("script '{script}'"));
            }
            add(&mut entries, &mut reserved, source, path.to_path_buf())?;
        }

        // Every asset hash the loaded world or its settings name, and what
        // the prefabs the game may spawn do (ADR-0120).
        let dump = engine_core::inspect::sim_to_json(&built.sim, 1, &built.dumpers);
        collect_dump_hashes(&dump, &mut hashes);
        if let Some(prefabs) = built.sim.resources.get::<engine_scene::Prefabs>() {
            let samples = engine_core::inspect::entities_to_json(prefabs.samples(), &built.dumpers);
            collect_entity_hashes(&samples, "spawnable prefab", &mut hashes);
        }
        let store = engine_assets::AssetStore::new(assets_dir);
        let mut missing: Vec<(String, String)> = Vec::new();
        for (hash, by) in &hashes {
            match store.path_for(hash).filter(|path| path.is_file()) {
                Some(source) => entries.push(Entry {
                    source,
                    dest: Path::new(ASSETS_DIR).join(&hash[0..2]).join(hash),
                }),
                None => missing.push((hash.clone(), by.clone())),
            }
        }
        if !missing.is_empty() {
            return Err(CliError::package_assets_missing(assets_dir, &missing));
        }

        if let Some(notes) = notes {
            if !notes.is_file() {
                return Err(CliError::package_notes_not_found(notes));
            }
            entries.push(Entry {
                source: notes.to_path_buf(),
                dest: PathBuf::from(NOTES_FILE),
            });
        }

        // Stage beside `out`, so a failure never leaves half a package
        // where the old one was.
        let out_name = out
            .file_name()
            .ok_or_else(|| CliError::package_out_unusable(out, "it doesn't name a directory"))?;
        check_out(out)?;
        let mut staging_name = out_name.to_os_string();
        staging_name.push(".partial");
        let staging = out.with_file_name(staging_name);
        if staging.exists() {
            std::fs::remove_dir_all(&staging)
                .map_err(|e| CliError::package_io("remove", &staging, &e))?;
        }

        let profile = if release { "release" } else { "debug" };
        let manifest = PackageManifest {
            format: MANIFEST_FORMAT,
            game: self.name.to_string(),
            engine_version: env!("CARGO_PKG_VERSION").to_string(),
            profile: profile.to_string(),
            scene: scene_dest.clone(),
            assets_dir: PathBuf::from(ASSETS_DIR),
            notes: notes.map(|_| PathBuf::from(NOTES_FILE)),
        };
        let result = (|| {
            let mut bytes = 0;
            for entry in &entries {
                let dest = staging.join(&entry.dest);
                if let Some(parent) = dest.parent() {
                    std::fs::create_dir_all(parent)
                        .map_err(|e| CliError::package_io("create", parent, &e))?;
                }
                bytes += std::fs::copy(&entry.source, &dest)
                    .map_err(|e| CliError::package_io("copy", &entry.source, &e))?;
            }
            let readme = readme(self, &binary_name, &scene_name, notes.is_some(), profile);
            let manifest_text = format!(
                "# Written by `{} package` (ADR-0044). The binary next to this file\n\
                 # reads it at startup to find its scene and assets in this directory.\n{}",
                self.name,
                toml::to_string(&manifest).expect("the manifest is plain strings and paths")
            );
            for (name, text) in [(README_FILE, readme), (MANIFEST_FILE, manifest_text)] {
                let dest = staging.join(name);
                std::fs::write(&dest, &text)
                    .map_err(|e| CliError::package_io("write", &dest, &e))?;
                bytes += text.len() as u64;
            }

            // The check: the staged package, loaded the way its binary will.
            let packaged = self.clone().with_package_at(&staging)?;
            let staged_scene = staging.join(&scene_dest);
            SimSource::Scene(staged_scene)
                .build_with_scripts(&packaged, 1, &packaged.assets_dir)
                .map_err(|e| CliError::package_verify_failed(out, &e))?;

            if out.exists() {
                std::fs::remove_dir_all(out)
                    .map_err(|e| CliError::package_io("remove", out, &e))?;
            }
            std::fs::rename(&staging, out)
                .map_err(|e| CliError::package_io("rename", &staging, &e))?;
            Ok(bytes)
        })();
        let bytes = match result {
            Ok(bytes) => bytes,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&staging);
                return Err(e);
            }
        };

        Ok(PackageReport {
            game: self.name.to_string(),
            out: out.display().to_string(),
            binary: slash(&binary_name),
            profile,
            scene: slash(&scene_dest),
            prefab_files,
            scripts,
            assets: hashes.into_keys().collect(),
            notes: notes.map(|_| NOTES_FILE.to_string()),
            files: entries.len() + 2,
            bytes,
        })
    }
}

/// Queues `source` for `dest`, unless something already claimed `dest`.
fn add(
    entries: &mut Vec<Entry>,
    reserved: &mut BTreeSet<PathBuf>,
    source: PathBuf,
    dest: PathBuf,
) -> Result<(), CliError> {
    if !reserved.insert(dest.clone()) {
        return Err(CliError::package_path_conflict(&dest));
    }
    entries.push(Entry { source, dest });
    Ok(())
}

/// `out` may not exist yet, or be an empty directory, or an earlier
/// package (it has a manifest), which is replaced. Anything else is left
/// alone.
fn check_out(out: &Path) -> Result<(), CliError> {
    if !out.exists() {
        return Ok(());
    }
    if !out.is_dir() {
        return Err(CliError::package_out_unusable(out, "it's a file"));
    }
    if out.join(MANIFEST_FILE).is_file() {
        return Ok(());
    }
    let empty = std::fs::read_dir(out)
        .map_err(|e| CliError::package_io("read", out, &e))?
        .next()
        .is_none();
    if empty {
        Ok(())
    } else {
        Err(CliError::package_out_unusable(
            out,
            "it isn't empty and isn't an earlier package (no weft-package.toml)",
        ))
    }
}

/// A relative path that stays below where it starts: no root, no `..`.
fn is_portable(path: &Path) -> bool {
    path.components().next().is_some()
        && path
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
}

/// A package-relative path with `/` separators, for reports.
fn slash(path: &Path) -> String {
    path.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

/// Every asset hash in a world dump's entities and environment settings,
/// with the first place each was seen (`"entity 'barrel' Material"`,
/// `"[environment] map"`). The dump covers every registered component,
/// a game's own included, so a hash a game component holds (a list of bird
/// calls, a mesh kept aside) is found without the engine knowing its shape.
fn collect_dump_hashes(dump: &serde_json::Value, hashes: &mut BTreeMap<String, String>) {
    if let Some(entities) = dump["entities"].as_array() {
        collect_entity_hashes(entities, "entity", hashes);
    }
    if let Some(environment) = dump["environment"].as_object() {
        for (key, value) in environment {
            walk(value, &format!("[environment] {key}"), hashes);
        }
    }
}

/// The same of dumped `entities`, each called a `kind`.
fn collect_entity_hashes(
    entities: &[serde_json::Value],
    kind: &str,
    hashes: &mut BTreeMap<String, String>,
) {
    for entity in entities {
        let name = entity["components"]["SceneName"]
            .as_str()
            .or(entity["entity"].as_str())
            .unwrap_or("?");
        if let Some(components) = entity["components"].as_object() {
            for (component, value) in components {
                walk(value, &format!("{kind} '{name}' {component}"), hashes);
            }
        }
    }
}

fn walk(value: &serde_json::Value, location: &str, hashes: &mut BTreeMap<String, String>) {
    match value {
        serde_json::Value::String(s) if engine_assets::is_hash(s) => {
            hashes
                .entry(s.clone())
                .or_insert_with(|| location.to_string());
        }
        serde_json::Value::Array(items) => items.iter().for_each(|v| walk(v, location, hashes)),
        serde_json::Value::Object(map) => map.values().for_each(|v| walk(v, location, hashes)),
        _ => {}
    }
}

/// The asset hashes a script's source names (`engine.play_sound("<hash>")`):
/// every whole word of exactly 64 lowercase hex digits.
fn hashes_in_text(text: &str) -> Vec<String> {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|word| engine_assets::is_hash(word))
        .map(str::to_string)
        .collect()
}

/// The package's generated `README.md`: what it is and how to run it.
fn readme(game: &Game, binary: &Path, scene: &Path, has_notes: bool, profile: &str) -> String {
    let bin = binary.display();
    let mut text = format!("# {}\n\n", game.name);
    if !game.about.is_empty() {
        text.push_str(&format!("{}\n\n", game.about));
    }
    if has_notes {
        text.push_str(&format!(
            "Controls, credits and licences are in [{NOTES_FILE}]({NOTES_FILE}).\n\n"
        ));
    }
    text.push_str(&format!(
        "A standalone build of `{scene}`, packaged by the Weft engine {version} ({profile} build, {os} {arch}).\n\n\
         ## Running\n\n\
         Keep this directory's files together; the directory itself can live anywhere.\n\
         `./{bin}` finds its scene and assets through `{MANIFEST_FILE}` next to it,\n\
         whatever the working directory.\n\n\
         ```\n\
         ./{bin}                                 # play in a window; Esc quits\n\
         ./{bin} render --to shot.png            # one frame, headless (no window or display needed)\n\
         ./{bin} inspect --format json           # the scene's world state as JSON, headless\n\
         ./{bin} --help                          # every command\n\
         ```\n\n\
         ## Requirements\n\n\
         - {os} on {arch}, with a C library at least as new as the build machine's. Only Linux has been verified.\n\
         - A Vulkan driver (Mesa's radv/anv, a vendor driver, or lavapipe for software rendering).\n\
         - ALSA's `libasound.so.2`. With no sound device the game runs silently.\n\
         - A desktop session (Wayland or X11) to play; the headless commands need none.\n\n\
         ## Contents\n\n\
         - `{bin}`: the game.\n\
         - `{SCENES_DIR}/`: the scene and its prefab files.\n\
         - `{ASSETS_DIR}/`: the content-addressed assets the scene uses.\n\
         - `{MANIFEST_FILE}`: where the game finds them.\n",
        scene = scene.display(),
        version = env!("CARGO_PKG_VERSION"),
        os = std::env::consts::OS,
        arch = std::env::consts::ARCH,
    ));
    if has_notes {
        text.push_str(&format!(
            "- `{NOTES_FILE}`: the game's own notes for players.\n"
        ));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_are_whole_64_digit_lowercase_hex_words() {
        let h = "8177c945026317eac5e844ce58204a1e81037b48f8d709a5f3c4ab94cd01b917";
        let text = format!(
            "engine.play_sound(\"{h}\", 0.6) -- {}x {} {h}0",
            &h[..63],
            h.to_uppercase()
        );
        assert_eq!(hashes_in_text(&text), vec![h.to_string()]);
    }

    #[test]
    fn portable_paths_are_relative_and_stay_inside() {
        assert!(is_portable(Path::new("props.toml")));
        assert!(is_portable(Path::new("lib/props.toml")));
        assert!(!is_portable(Path::new("../props.toml")));
        assert!(!is_portable(Path::new("lib/../../x")));
        assert!(!is_portable(Path::new("/abs/props.toml")));
        assert!(!is_portable(Path::new("")));
    }

    #[test]
    fn dump_hashes_name_where_they_came_from() {
        let h = "ab".repeat(32);
        let dump = serde_json::json!({
            "entities": [{"entity": "0v1", "components": {
                "SceneName": "birds",
                "Birdsong": {"calls": [{"clip": h, "volume": 0.3}]},
            }}],
            "environment": {"map": null, "sky_color": [0.1, 0.2, 0.3]},
        });
        let mut hashes = BTreeMap::new();
        collect_dump_hashes(&dump, &mut hashes);
        assert_eq!(
            hashes.into_iter().collect::<Vec<_>>(),
            vec![(h, "entity 'birds' Birdsong".to_string())]
        );
    }
}
