use std::cell::{Cell, RefCell};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::Once;

use serde::Serialize;

/// The sample rates `mix` accepts, in Hz.
pub const SAMPLE_RATES: std::ops::RangeInclusive<u32> = 8_000..=192_000;
/// The most frames one `render` may time (`--frames`, ADR-0075).
pub const MAX_RENDER_FRAMES: u32 = 1_000;

thread_local! {
    /// How many [`catch_panic`] calls this thread is inside.
    static CATCHING: Cell<u32> = const { Cell::new(0) };
    /// Where this thread's last caught panic happened.
    static PANICKED_AT: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Runs `f`, turning a panic into an `INTERNAL_PANIC` error, so a bug still
/// answers in the envelope. Inside it the usual panic message isn't printed
/// (the error carries it); `RUST_BACKTRACE` brings it back.
pub fn catch_panic<T>(f: impl FnOnce() -> T) -> Result<T, CliError> {
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let caught = CATCHING.get() > 0;
            if caught {
                PANICKED_AT.set(info.location().map(|l| l.to_string()));
            }
            if !caught || std::env::var_os("RUST_BACKTRACE").is_some() {
                previous(info);
            }
        }));
    });
    CATCHING.set(CATCHING.get() + 1);
    let result = catch_unwind(AssertUnwindSafe(f));
    CATCHING.set(CATCHING.get() - 1);
    result.map_err(|payload| {
        let panic = payload
            .downcast_ref::<&str>()
            .map(|s| s.to_string())
            .or_else(|| payload.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "a panic with no message".to_string());
        CliError::internal_panic(&panic, PANICKED_AT.take())
    })
}

#[derive(Debug, Serialize)]
pub struct CliError {
    pub code: &'static str,
    pub message: String,
    #[serde(default)]
    pub context: serde_json::Value,
}

impl CliError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            context: serde_json::Value::Null,
        }
    }

    pub fn with_context(mut self, context: serde_json::Value) -> Self {
        self.context = context;
        self
    }

    /// The engine (or a game's system) panicked: a bug, not bad input.
    pub fn internal_panic(panic: &str, location: Option<String>) -> Self {
        Self::new(
            "INTERNAL_PANIC",
            format!("internal error (please report it): {panic}"),
        )
        .with_context(serde_json::json!({ "location": location }))
    }

    pub fn unknown_scenario(name: &str) -> Self {
        Self::new(
            "SCENARIO_NOT_FOUND",
            format!(
                "no scenario named '{name}' (available: {})",
                crate::scenarios::names().join(", ")
            ),
        )
        .with_context(
            serde_json::json!({ "requested": name, "available": crate::scenarios::names() }),
        )
    }

    pub fn invalid_ticks(ticks: u64) -> Self {
        Self::new(
            "INVALID_TICKS",
            format!("ticks must be greater than 0, got {ticks}"),
        )
    }

    /// `render --frames` of 0 or past [`MAX_RENDER_FRAMES`].
    pub fn invalid_frames(frames: u32) -> Self {
        Self::new(
            "INVALID_FRAMES",
            format!("frames must be from 1 to {MAX_RENDER_FRAMES}, got {frames}"),
        )
        .with_context(serde_json::json!({ "frames": frames, "max": MAX_RENDER_FRAMES }))
    }

    /// `render`'s `from` and `every` (ADR-0129) that don't make a sequence,
    /// or what doesn't go with one. `field` is the one to change.
    pub fn invalid_sequence(field: &str, reason: String) -> Self {
        Self::new("INVALID_SEQUENCE", reason).with_context(serde_json::json!({ "field": field }))
    }

    /// `run_and_dump_snapshots` asked to dump every 0 ticks.
    pub fn invalid_dump_every() -> Self {
        Self::new(
            "INVALID_DUMP_EVERY",
            "dump_every must be greater than 0, got 0",
        )
    }

    /// A replay whose snapshots, all in one answer, would take gigabytes.
    pub fn replay_too_large(entities: u64, snapshots: u64, max: u64) -> Self {
        Self::new(
            "REPLAY_TOO_LARGE",
            format!(
                "{snapshots} snapshots of {entities} entities are too many to answer with at once \
                 (at most {max} entities over all of them); raise the recording's dump_every, or \
                 use the CLI's replay, which prints each as it's taken"
            ),
        )
        .with_context(serde_json::json!({
            "entities": entities,
            "snapshots": snapshots,
            "max": max,
        }))
    }

    /// A `mix` sample rate outside 8,000–192,000 Hz: 0 would write an
    /// empty WAV, and a huge one an enormous buffer.
    pub fn invalid_sample_rate(sample_rate: u32) -> Self {
        Self::new(
            "INVALID_SAMPLE_RATE",
            format!(
                "sample rate must be between {} and {} Hz, got {sample_rate}",
                SAMPLE_RATES.start(),
                SAMPLE_RATES.end()
            ),
        )
        .with_context(serde_json::json!({
            "sample_rate": sample_rate,
            "min": SAMPLE_RATES.start(),
            "max": SAMPLE_RATES.end(),
        }))
    }

    /// Command-line arguments clap rejected (an unknown flag, a missing
    /// value, a value that doesn't parse). `kind` is clap's error kind in
    /// snake case; `argument` is the offending argument, when clap names
    /// one.
    pub fn invalid_args(kind: &str, argument: Option<&str>, message: impl Into<String>) -> Self {
        Self::new("INVALID_ARGS", message)
            .with_context(serde_json::json!({ "kind": kind, "argument": argument }))
    }

    /// For a request that never reached command-specific validation at all —
    /// e.g. `engine-mcp`'s MCP transport rejecting a tool call whose
    /// arguments don't match the tool's declared schema (a missing required
    /// field, a wrong type) before the tool body runs. `message` is
    /// transport-supplied and already human-readable.
    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self::new("INVALID_PARAMS", message)
    }

    /// `<binary> mcp` on a binary whose `Game` has no MCP server wired in
    /// (`Game::mcp` is `None`) — the stock `engine` binary, say, whose MCP
    /// server is the separate `engine-mcp` binary.
    pub fn mcp_unavailable(binary: &str) -> Self {
        Self::new(
            "MCP_UNAVAILABLE",
            format!(
                "'{binary}' has no MCP server built in (use `engine-mcp`, or wire one in with `Game::with_mcp`)"
            ),
        )
        .with_context(serde_json::json!({ "binary": binary }))
    }

    /// `package` from a debug build without `--allow-debug` (ADR-0044): a
    /// debug renderer is far too slow to hand to a player.
    pub fn package_debug_build(binary: &std::path::Path) -> Self {
        Self::new(
            "PACKAGE_DEBUG_BUILD",
            format!(
                "'{}' is a debug build; package a release build (`cargo run --release -p <game> -- package ...`) or pass --allow-debug",
                binary.display()
            ),
        )
        .with_context(serde_json::json!({ "binary": binary.display().to_string() }))
    }

    /// Asset hashes the scene (or one of its scripts) references that the
    /// store doesn't have. `context.missing` lists every one, each with
    /// what referenced it, so one run reports them all.
    pub fn package_assets_missing(
        assets_dir: &std::path::Path,
        missing: &[(String, String)],
    ) -> Self {
        let list: Vec<_> = missing
            .iter()
            .map(|(hash, by)| serde_json::json!({ "hash": hash, "referenced_by": by }))
            .collect();
        let (hash, by) = &missing[0];
        Self::new(
            "PACKAGE_ASSET_MISSING",
            format!(
                "{} referenced asset(s) missing from '{}' (first: {hash}, referenced by {by})",
                missing.len(),
                assets_dir.display()
            ),
        )
        .with_context(serde_json::json!({
            "assets_dir": assets_dir.display().to_string(),
            "missing": list,
        }))
    }

    /// A prefab file or script the package can't carry to the same relative
    /// place: absolute, outside the scene's directory, or climbing out with
    /// `..`. `kind` is `"prefab_file"` or `"script"`.
    pub fn package_unportable_path(kind: &str, path: &std::path::Path, why: &str) -> Self {
        Self::new(
            "PACKAGE_UNPORTABLE_PATH",
            format!("{kind} '{}' can't be packaged: {why}", path.display()),
        )
        .with_context(serde_json::json!({ "kind": kind, "path": path.display().to_string() }))
    }

    /// Two things the package would write to the same place (a script
    /// named like the binary, `README.md`, or the asset store, say).
    pub fn package_path_conflict(path: &std::path::Path) -> Self {
        Self::new(
            "PACKAGE_PATH_CONFLICT",
            format!(
                "two packaged files would both be written to '{}'",
                path.display()
            ),
        )
        .with_context(serde_json::json!({ "path": path.display().to_string() }))
    }

    /// `--out` exists and is neither empty nor an earlier package (it has
    /// no `weft-package.toml`), so replacing it could destroy someone's
    /// files; or it names no directory at all (`.`, `/`).
    pub fn package_out_unusable(out: &std::path::Path, why: &str) -> Self {
        Self::new(
            "PACKAGE_OUT_UNUSABLE",
            format!("can't package into '{}': {why}", out.display()),
        )
        .with_context(serde_json::json!({ "out": out.display().to_string() }))
    }

    pub fn package_notes_not_found(path: &std::path::Path) -> Self {
        Self::new(
            "PACKAGE_NOTES_NOT_FOUND",
            format!("notes file '{}' not found", path.display()),
        )
        .with_context(serde_json::json!({ "path": path.display().to_string() }))
    }

    /// Reading a source file or writing into the package failed.
    pub fn package_io(op: &str, path: &std::path::Path, source: &std::io::Error) -> Self {
        Self::new(
            "PACKAGE_IO_ERROR",
            format!("failed to {op} '{}': {source}", path.display()),
        )
        .with_context(serde_json::json!({ "op": op, "path": path.display().to_string() }))
    }

    /// The staged package didn't load from its own directory. `cause` is
    /// the underlying error (a scene or script error, usually).
    pub fn package_verify_failed(out: &std::path::Path, cause: &CliError) -> Self {
        Self::new(
            "PACKAGE_VERIFY_FAILED",
            format!(
                "the packaged scene in '{}' doesn't load: {}",
                out.display(),
                cause.message
            ),
        )
        .with_context(serde_json::json!({ "out": out.display().to_string(), "cause": cause }))
    }

    /// A `weft-package.toml` next to the running binary that can't be
    /// used: unreadable, malformed, a different format version or game, or
    /// paths that leave the package.
    pub fn package_manifest_invalid(path: &std::path::Path, why: &str) -> Self {
        Self::new(
            "PACKAGE_MANIFEST_INVALID",
            format!("package manifest '{}' is invalid: {why}", path.display()),
        )
        .with_context(serde_json::json!({ "path": path.display().to_string() }))
    }

    pub fn recording_read_failed(path: &str, source: &std::io::Error) -> Self {
        Self::new(
            "RECORDING_READ_ERROR",
            format!("failed to read recording file '{path}': {source}"),
        )
        .with_context(serde_json::json!({ "path": path }))
    }

    /// A recording that isn't valid JSON or TOML, or has a field that
    /// isn't a recording's. `context.line` is where, when known.
    pub fn recording_parse_failed(
        path: &str,
        source: &dyn std::fmt::Display,
        line: Option<usize>,
    ) -> Self {
        Self::new(
            "RECORDING_PARSE_ERROR",
            format!("failed to parse recording file '{path}': {source}"),
        )
        .with_context(serde_json::json!({ "path": path, "line": line }))
    }

    pub fn recording_invalid_source(path: &str) -> Self {
        Self::new(
            "RECORDING_INVALID_SOURCE",
            format!("recording file '{path}' must specify exactly one of 'scenario' or 'scene'"),
        )
        .with_context(serde_json::json!({ "path": path }))
    }

    /// `run`, `render` or `mix` given a recording of a scenario: they take
    /// a scene file.
    pub fn recording_needs_scene(path: &str, operation: &str, scenario: &str) -> Self {
        Self::new(
            "RECORDING_INVALID_SOURCE",
            format!(
                "`{operation}` takes a scene file, and recording file '{path}' names the \
                 scenario '{scenario}'"
            ),
        )
        .with_context(serde_json::json!({ "path": path, "scenario": scenario }))
    }

    /// A recording this engine can't replay as written: a `version` other
    /// than 1 or a `dump_every` of 0. `context.field` names which.
    pub fn recording_invalid(path: &str, field: &str, why: &str) -> Self {
        Self::new(
            "RECORDING_INVALID",
            format!("recording file '{path}' can't be replayed: {why}"),
        )
        .with_context(serde_json::json!({ "path": path, "field": field }))
    }

    /// A recording's input entry that can't be replayed (ADR-0091): it
    /// lasts no ticks, runs past the recording's last tick, does nothing,
    /// or moves the mouse or wheel by a non-finite amount. `context.field`
    /// is the entry's field (`inputs[2].at`), `entry` its index.
    pub fn recording_invalid_input(path: &str, field: &str, entry: usize, why: &str) -> Self {
        Self::new(
            "RECORDING_INVALID",
            format!("recording file '{path}' can't be replayed: {field}: {why}"),
        )
        .with_context(serde_json::json!({ "path": path, "field": field, "entry": entry }))
    }

    /// A recording's input holding a key or mouse button with no such
    /// name. `context.available` lists the names there are (exact case).
    pub fn recording_unknown_input(
        path: &str,
        field: &str,
        entry: usize,
        name: &str,
        kind: &str,
        available: impl Iterator<Item = &'static str>,
    ) -> Self {
        Self::new(
            "RECORDING_UNKNOWN_INPUT",
            format!(
                "recording file '{path}': {field}: '{name}' isn't a {kind} name (names are \
                 exact case, like \"W\", \"LeftShift\" or \"Left\")"
            ),
        )
        .with_context(serde_json::json!({
            "path": path,
            "field": field,
            "entry": entry,
            "name": name,
            "available": available.collect::<Vec<_>>(),
        }))
    }

    /// `context` always has `path`; an unknown component or system also
    /// names it (and its entity), so an agent can tell "this scene needs a
    /// game's own binary" (ADR-0029) from a typo without parsing `message`.
    /// Prefab errors (ADR-0035) name the prefab, and the entity, part, or
    /// prefab file involved; a component error on an entity expanded from a
    /// prefab names the prefab too, since the bad value may live there.
    /// Nested prefabs and library includes (ADR-0056) add the chain: a
    /// cycle's `chain`, a library's `included_from`, and an unknown prefab
    /// placed by another prefab's part (`in_prefab`, `part`). A missing
    /// companion component (ADR-0064) names the `component` that needs it
    /// and every one `missing`.
    pub fn from_scene_error(path: &std::path::Path, source: &engine_scene::SceneError) -> Self {
        use engine_scene::SceneError;
        let mut context = serde_json::json!({ "path": path.display().to_string() });
        match source {
            SceneError::UnknownComponent {
                entity,
                prefab,
                component,
                ..
            }
            | SceneError::ComponentDeserializeFailed {
                entity,
                prefab,
                component,
                ..
            } => {
                context["entity"] = entity.as_str().into();
                context["component"] = component.as_str().into();
                if let Some(prefab) = prefab {
                    context["prefab"] = prefab.as_str().into();
                }
            }
            SceneError::MissingComponent {
                entity,
                prefab,
                component,
                missing,
                ..
            } => {
                context["entity"] = entity.as_str().into();
                context["component"] = component.as_str().into();
                context["missing"] = serde_json::json!(missing);
                if let Some(prefab) = prefab {
                    context["prefab"] = prefab.as_str().into();
                }
            }
            SceneError::ComponentConflict {
                entity,
                prefab,
                component,
                conflicts,
                ..
            } => {
                context["entity"] = entity.as_str().into();
                context["component"] = component.as_str().into();
                context["conflicts"] = serde_json::json!(conflicts);
                if let Some(prefab) = prefab {
                    context["prefab"] = prefab.as_str().into();
                }
            }
            SceneError::InvalidFluid { fluid, reason, .. } => {
                context["fluid"] = fluid.as_str().into();
                context["reason"] = reason.as_str().into();
            }
            SceneError::UnknownFluid {
                entity,
                prefab,
                fluid,
                available,
                ..
            } => {
                context["entity"] = entity.as_str().into();
                context["fluid"] = fluid.as_str().into();
                context["available"] = serde_json::json!(available);
                if let Some(prefab) = prefab {
                    context["prefab"] = prefab.as_str().into();
                }
            }
            SceneError::UnknownSystem { system, .. } => {
                context["system"] = system.as_str().into();
            }
            SceneError::PrefabReadFailed {
                file,
                included_from,
                ..
            }
            | SceneError::PrefabParseFailed {
                file,
                included_from,
                ..
            } => {
                context["prefab_file"] = file.as_str().into();
                if !included_from.is_empty() {
                    context["included_from"] = serde_json::json!(included_from);
                }
            }
            SceneError::DuplicatePrefab {
                prefab, defined_in, ..
            } => {
                context["prefab"] = prefab.as_str().into();
                context["defined_in"] = serde_json::json!(defined_in);
            }
            SceneError::UnknownPrefab {
                used_by,
                prefab,
                available,
                ..
            } => {
                match used_by {
                    engine_scene::PrefabUser::Entity(entity) => {
                        context["entity"] = entity.as_str().into();
                    }
                    engine_scene::PrefabUser::Part {
                        prefab: in_prefab,
                        part,
                    } => {
                        context["in_prefab"] = in_prefab.as_str().into();
                        context["part"] = part.as_str().into();
                    }
                    engine_scene::PrefabUser::Spawnable | engine_scene::PrefabUser::Spawn => {}
                }
                context["prefab"] = prefab.as_str().into();
                context["available"] = serde_json::json!(available);
            }
            SceneError::NotSpawnable {
                prefab, spawnable, ..
            } => {
                context["prefab"] = prefab.as_str().into();
                context["spawnable"] = serde_json::json!(spawnable);
            }
            SceneError::InvalidPrefab { prefab, part, .. } => {
                context["prefab"] = prefab.as_str().into();
                if let Some(part) = part {
                    context["part"] = part.as_str().into();
                }
            }
            SceneError::PrefabCycle { chain, .. }
            | SceneError::PrefabIncludeCycle { chain, .. } => {
                context["chain"] = serde_json::json!(chain);
            }
            SceneError::InvalidInstance {
                entity,
                prefab,
                part,
                ..
            } => {
                context["entity"] = entity.as_str().into();
                if let Some(prefab) = prefab {
                    context["prefab"] = prefab.as_str().into();
                }
                if let Some(part) = part {
                    context["part"] = part.as_str().into();
                }
            }
            SceneError::Hierarchy { source, .. } => {
                if let Some(entity) = &source.entity {
                    context["entity"] = entity.as_str().into();
                }
            }
            SceneError::GroundNoTerrain { entity, .. } => {
                context["entity"] = entity.as_str().into();
            }
            SceneError::GroundOffTerrain {
                entity,
                placement,
                point,
                ..
            } => {
                context["entity"] = entity.as_str().into();
                context["point"] = serde_json::json!(point);
                if let Some(placement) = placement {
                    context["placement"] = (*placement).into();
                }
            }
            SceneError::GroundHeightmap {
                terrain,
                hash,
                source,
                ..
            } => {
                context["terrain"] = terrain.as_str().into();
                context["hash"] = hash.as_str().into();
                context["cause"] = source.code().into();
            }
            SceneError::ReadFailed { .. }
            | SceneError::ParseFailed { .. }
            | SceneError::GroundNoAssetStore { .. } => {}
        }
        Self::new(source.code(), source.to_string()).with_context(context)
    }

    pub fn from_render_error(source: &engine_render::RenderError) -> Self {
        let error = Self::new(source.code(), source.to_string());
        match source {
            engine_render::RenderError::InvalidMsaa(requested) => {
                error.with_context(serde_json::json!({ "requested": requested }))
            }
            // A non-finite strength serializes as `null`; the message
            // still names it.
            engine_render::RenderError::InvalidBloom(bloom) => {
                error.with_context(serde_json::json!({ "bloom": bloom }))
            }
            engine_render::RenderError::InvalidShadowDistance {
                shadow_distance,
                near,
            } => error.with_context(
                serde_json::json!({ "shadow_distance": shadow_distance, "near": near }),
            ),
            engine_render::RenderError::InvalidSize { width, height, max } => error
                .with_context(serde_json::json!({ "width": width, "height": height, "max": max })),
            engine_render::RenderError::InvalidCamera { entity, .. } => {
                error.with_context(serde_json::json!({ "entity": entity }))
            }
            engine_render::RenderError::UnknownCamera {
                camera,
                available,
                relative_to,
                ..
            } => {
                if *relative_to {
                    error.with_context(serde_json::json!({ "relative_to": camera }))
                } else {
                    error.with_context(
                        serde_json::json!({ "camera": camera, "available": available }),
                    )
                }
            }
            engine_render::RenderError::InvalidMaterial { entity, .. }
            | engine_render::RenderError::InvalidTransform { entity, .. } => {
                error.with_context(serde_json::json!({ "entity": entity }))
            }
            engine_render::RenderError::TextureTooLarge {
                hash,
                width,
                height,
                max,
                ..
            } => error.with_context(serde_json::json!({
                "hash": hash, "width": width, "height": height, "max": max,
            })),
            engine_render::RenderError::TextureUseMismatch { hash, stored, used } => error
                .with_context(serde_json::json!({
                    "hash": hash, "stored": stored, "used": used,
                })),
            engine_render::RenderError::InvalidLight { entity, .. } => {
                error.with_context(serde_json::json!({ "entity": entity }))
            }
            engine_render::RenderError::InvalidMeshLod { entity, .. } => {
                error.with_context(serde_json::json!({ "entity": entity }))
            }
            engine_render::RenderError::InvalidTerrain { entity, .. } => {
                error.with_context(serde_json::json!({ "entity": entity }))
            }
            engine_render::RenderError::InvalidScatter { entity, .. } => {
                error.with_context(serde_json::json!({ "entity": entity }))
            }
            engine_render::RenderError::InvalidSway { entity, .. }
            | engine_render::RenderError::InvalidViewModel { entity, .. }
            | engine_render::RenderError::InvalidOptic { entity, .. }
            | engine_render::RenderError::InvalidHudQuad { entity, .. } => {
                error.with_context(serde_json::json!({ "entity": entity }))
            }
            engine_render::RenderError::TooManyInstances { instances, max } => {
                error.with_context(serde_json::json!({ "instances": instances, "max": max }))
            }
            engine_render::RenderError::InvalidLightProbe { entity, .. } => {
                error.with_context(serde_json::json!({ "entity": entity }))
            }
            engine_render::RenderError::TooManyLightProbes(probes) => error.with_context(
                serde_json::json!({ "probes": probes, "max": engine_render::MAX_LIGHT_PROBES }),
            ),
            engine_render::RenderError::InvalidDecal { entity, .. }
            | engine_render::RenderError::InvalidWater { entity, .. }
            | engine_render::RenderError::InvalidStream { entity, .. }
            | engine_render::RenderError::InvalidLiveWater { entity, .. }
            | engine_render::RenderError::InvalidLiquidBox { entity, .. }
            | engine_render::RenderError::InvalidCombustion { entity, .. }
            | engine_render::RenderError::InvalidRibbon { entity, .. }
            | engine_render::RenderError::InvalidBeam { entity, .. } => {
                error.with_context(serde_json::json!({ "entity": entity }))
            }
            engine_render::RenderError::UnknownFluid {
                entity,
                fluid,
                available,
            } => error.with_context(serde_json::json!({
                "entity": entity, "fluid": fluid, "available": available,
            })),
            engine_render::RenderError::TooManyDecals(decals) => error.with_context(
                serde_json::json!({ "decals": decals, "max": engine_render::MAX_DECALS }),
            ),
            engine_render::RenderError::InvalidParticleEmitter { entity, .. } => {
                error.with_context(serde_json::json!({ "entity": entity }))
            }
            engine_render::RenderError::MultipleShadowCasters(casters) => {
                error.with_context(serde_json::json!({ "casters": casters, "max": 1 }))
            }
            engine_render::RenderError::ShadowBudgetExceeded { views, casters } => error
                .with_context(serde_json::json!({
                    "views": views,
                    "budget": engine_render::MAX_LOCAL_SHADOW_VIEWS,
                    "casters": casters
                        .iter()
                        .map(|(entity, kind, views)| {
                            serde_json::json!({ "entity": entity, "type": kind, "views": views })
                        })
                        .collect::<Vec<_>>(),
                })),
            engine_render::RenderError::TooManyParticles(particles) => error.with_context(
                serde_json::json!({ "particles": particles, "max": engine_render::MAX_PARTICLES }),
            ),
            engine_render::RenderError::MsaaUnsupported {
                requested,
                supported,
            } => error.with_context(
                serde_json::json!({ "requested": requested, "supported": supported }),
            ),
            _ => error,
        }
    }

    pub fn from_asset_error(source: &engine_assets::AssetError) -> Self {
        let error = Self::new(source.code(), source.to_string());
        match source.context() {
            Some(context) => error.with_context(context),
            None => error,
        }
    }

    pub fn from_script_error(source: &engine_script::ScriptError) -> Self {
        Self::new(source.code(), source.to_string())
    }

    /// Like `from_script_error`, but for `ScriptHost::dispatch`'s result —
    /// which deliberately collects *every* per-entity error in a tick
    /// rather than stopping at the first (see its own doc comment). The
    /// primary `code`/`message` come from the first error (unchanged
    /// behavior for the common single-error case), but every error is
    /// listed in `context` so a second (or third...) bad script isn't
    /// silently dropped on the floor — `errors` must be non-empty.
    pub fn from_script_errors(
        world: &hecs::World,
        tick: u64,
        errors: &[(hecs::Entity, engine_script::ScriptError)],
    ) -> Self {
        let (_, first) = &errors[0];
        Self::from_script_error(first).with_context(serde_json::json!({
            "tick": tick,
            "errors": errors.iter().map(|(entity, e)| serde_json::json!({
                "entity": engine_core::entity_label(world, *entity),
                "code": e.code(),
                "message": e.to_string(),
            })).collect::<Vec<_>>(),
        }))
    }

    pub fn from_audio_error(source: &engine_audio::AudioError) -> Self {
        Self::new(source.code(), source.to_string())
    }

    /// A registered system (`system`) failed mid-tick (`tick`) — see
    /// [ADR-0017](../../../docs/decisions/0017-system-error-channel.md).
    /// `error.code` is the domain-specific code the failing system's own
    /// underlying error type already defines (e.g. `ASSET_NOT_FOUND`,
    /// `AUDIO_CLIP_DECODE_ERROR`), reused verbatim rather than wrapped in a
    /// generic "system failed" code.
    pub fn from_system_error(
        system: &str,
        tick: u64,
        error: &engine_core::scheduler::SystemError,
    ) -> Self {
        let mut context = serde_json::json!({ "system": system, "tick": tick });
        if let Some(entity) = &error.entity {
            context["entity"] = entity.as_str().into();
        }
        Self::new(error.code, error.message.clone()).with_context(context)
    }

    pub fn unsupported_import_extension(path: &std::path::Path, extension: &str) -> Self {
        Self::new(
            "IMPORT_UNSUPPORTED_EXTENSION",
            format!(
                "don't know how to import '{}': unsupported extension '{extension}' (expected .gltf/.glb, a common image format, .hdr/.exr, .ttf/.otf, or .wav/.ogg)",
                path.display()
            ),
        )
        .with_context(serde_json::json!({ "path": path.display().to_string(), "extension": extension }))
    }

    /// `engine import`'s options (`--prefab`, `--kit`; ADR-0057) can't be
    /// satisfied: combined, given for a kind of file they don't apply to,
    /// an invalid prefab name or a texture cap of 0 (ADR-0103). `context.options` names the options.
    pub fn invalid_import_options(message: impl Into<String>, context: serde_json::Value) -> Self {
        Self::new("IMPORT_INVALID_OPTIONS", message).with_context(context)
    }

    pub fn import_write_failed(path: &std::path::Path, source: &std::io::Error) -> Self {
        Self::new(
            "IMPORT_WRITE_ERROR",
            format!(
                "failed to write import fragment to '{}': {source}",
                path.display()
            ),
        )
        .with_context(serde_json::json!({ "path": path.display().to_string() }))
    }

    pub fn play_window_init_failed(source: &str) -> Self {
        Self::new(
            "PLAY_WINDOW_INIT_ERROR",
            format!("failed to open a window for 'engine play': {source}"),
        )
    }

    pub fn play_event_loop_failed(source: &str) -> Self {
        Self::new(
            "PLAY_EVENT_LOOP_ERROR",
            format!("the 'engine play' event loop failed: {source}"),
        )
    }

    pub fn print(&self, json: bool) {
        if json {
            crate::commands::writeln_stderr(&serde_json::json!({ "error": self }).to_string());
        } else {
            crate::commands::writeln_stderr(&format!("error[{}]: {}", self.code, self.message));
        }
    }
}
