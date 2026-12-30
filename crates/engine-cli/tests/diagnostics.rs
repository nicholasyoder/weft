//! Audits the CLI's structured-error contract itself (per Phase 5's DoD),
//! rather than any one command's behavior — every other test file already
//! covers command-specific failures with a stderr substring check; this
//! file is the one place that asserts the `--format json` error envelope
//! actually parses as JSON and carries a stable `error.code`, and that the
//! human-format error line always starts with `error[CODE]:`. Failure
//! cases already exercised elsewhere (unknown scenario, missing recording
//! file, zero ticks, no-camera render, unsupported import extension,
//! broken Lua script under `--watch`) are not repeated here — only the
//! envelope-shape assertion and the handful of failure paths those files
//! don't reach yet (malformed TOML, a scene's dangling script reference
//! outside `--watch`, an ambiguous recording, two cameras).

use assert_cmd::Command;

/// Runs `engine` with `args` plus `--format json`, asserts it fails, and
/// returns stderr parsed as JSON — panicking with the raw stderr text if it
/// isn't valid JSON, since a malformed JSON error is exactly the silent
/// "gave the agent zero signal" failure mode this test exists to catch.
fn json_error(args: &[&str]) -> serde_json::Value {
    let mut full_args: Vec<&str> = args.to_vec();
    full_args.extend(["--format", "json"]);
    let output = Command::cargo_bin("engine-testbed")
        .unwrap()
        // On machines where the Vulkan loader picks a real GPU driver that
        // isn't Khronos-conformant (e.g. Mesa's RADV), Mesa prints a
        // "not a conformant Vulkan implementation" banner to stderr ahead of
        // our JSON. That's driver noise, not part of the error contract.
        .env("MESA_VK_IGNORE_CONFORMANCE_WARNING", "1")
        .args(&full_args)
        .output()
        .unwrap();
    assert!(
        !output.status.success(),
        "expected `engine {}` to fail",
        full_args.join(" ")
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    serde_json::from_str(&stderr).unwrap_or_else(|e| {
        panic!("stderr was not valid JSON ({e}): {stderr}");
    })
}

fn assert_error_code(args: &[&str], expected_code: &str) {
    let value = json_error(args);
    assert_eq!(
        value["error"]["code"],
        expected_code,
        "unexpected error envelope for `engine {}`: {value}",
        args.join(" ")
    );
    assert!(
        value["error"]["message"].is_string(),
        "error envelope missing a string message: {value}"
    );
}

#[test]
fn json_error_envelope_has_stable_code_and_message() {
    assert_error_code(
        &["test", "--scenario", "does-not-exist"],
        "SCENARIO_NOT_FOUND",
    );
}

#[test]
fn human_format_error_uses_error_code_prefix() {
    Command::cargo_bin("engine-testbed")
        .unwrap()
        .args(["test", "--scenario", "does-not-exist"])
        .assert()
        .failure()
        .stderr(predicates::str::starts_with("error[SCENARIO_NOT_FOUND]:"));
}

#[test]
fn malformed_scene_toml_is_a_structured_parse_error() {
    assert_error_code(
        &["run", "tests/fixtures/scenes/malformed.toml"],
        "SCENE_PARSE_ERROR",
    );
}

#[test]
fn scene_with_dangling_script_reference_is_a_structured_error_without_watch() {
    assert_error_code(
        &["run", "tests/fixtures/scenes/missing_script.toml"],
        "SCRIPT_READ_ERROR",
    );
}

/// Regression test for known-issues.md's "multi-script dispatch errors are
/// collected, then thrown away": `ScriptHost::dispatch` deliberately
/// gathers every per-entity error in a tick so one bad script doesn't hide
/// another's failure, but `step_and_dispatch_with_input` used to keep only
/// the first (`errors.into_iter().next()`). Both entities in this fixture
/// call an undefined function, so both errors must survive into the
/// envelope's `context.errors`, not just one.
#[test]
fn two_failing_scripts_in_the_same_tick_both_surface_in_the_error_context() {
    let value = json_error(&["run", "tests/fixtures/scenes/two_broken_scripts.toml"]);
    assert_eq!(value["error"]["code"], "SCRIPT_UNKNOWN_FUNCTION");
    let errors = value["error"]["context"]["errors"]
        .as_array()
        .unwrap_or_else(|| panic!("expected context.errors to be an array: {value}"));
    assert_eq!(
        errors.len(),
        2,
        "expected both broken_a's and broken_b's script errors, got: {value}"
    );
}

#[test]
fn ambiguous_recording_source_is_a_structured_error() {
    assert_error_code(
        &["replay", "tests/fixtures/recording_invalid_source.json"],
        "RECORDING_INVALID_SOURCE",
    );
}

#[test]
fn scene_with_two_cameras_is_a_structured_error() {
    let out = std::env::temp_dir().join(format!(
        "engine-cli-diagnostics-two-cameras-{}.png",
        std::process::id()
    ));
    assert_error_code(
        &[
            "render",
            "tests/fixtures/scenes/render_two_cameras.toml",
            "--to",
            out.to_str().unwrap(),
        ],
        "RENDER_MULTIPLE_CAMERAS",
    );
}

#[test]
fn unsupported_import_extension_json_envelope() {
    let dir = std::env::temp_dir().join(format!(
        "engine-cli-diagnostics-import-{}",
        std::process::id()
    ));
    assert_error_code(
        &[
            "import",
            "Cargo.toml",
            "--assets-dir",
            dir.join("assets").to_str().unwrap(),
        ],
        "IMPORT_UNSUPPORTED_EXTENSION",
    );
}

/// A usage error clap rejects is the same structured envelope as any other
/// failure, not clap's plain text, and still exits with status 2.
#[test]
fn a_usage_error_is_a_structured_invalid_args_error() {
    let value = json_error(&["run", "tests/fixtures/scenes/basic.toml", "--bogus"]);
    assert_eq!(value["error"]["code"], "INVALID_ARGS", "{value}");
    assert_eq!(value["error"]["context"]["kind"], "unknown_argument");
    assert_eq!(value["error"]["context"]["argument"], "--bogus");
    Command::cargo_bin("engine-testbed")
        .unwrap()
        .args(["run", "--bogus"])
        .assert()
        .code(2)
        .stderr(predicates::str::starts_with("error[INVALID_ARGS]:"));
}

#[test]
fn a_sample_rate_outside_the_supported_range_is_a_structured_error() {
    let out = std::env::temp_dir().join(format!(
        "engine-cli-diagnostics-rate-{}.wav",
        std::process::id()
    ));
    for rate in ["0", "1000000"] {
        assert_error_code(
            &[
                "mix",
                "tests/fixtures/scenes/mix_no_script.toml",
                "--to",
                out.to_str().unwrap(),
                "--sample-rate",
                rate,
            ],
            "INVALID_SAMPLE_RATE",
        );
    }
    assert!(!out.exists());
}

/// A recording this engine would replay wrongly (another version, an
/// input past its last tick, a zero `dump_every`) fails naming the field.
#[test]
fn a_recording_that_cant_be_replayed_as_written_is_a_structured_error() {
    let dir = std::env::temp_dir().join(format!("engine-cli-recording-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (field, edit) in [
        ("version", r#""version": 2"#),
        (
            "inputs[0].at",
            r#""inputs": [{"at": 5, "hold": ["Space"]}]"#,
        ),
        ("dump_every", r#""dump_every": 0"#),
    ] {
        let mut recording = serde_json::json!({
            "version": 1, "scenario": "basic", "seed": 1, "ticks": 3, "inputs": []
        });
        let patch: serde_json::Value = serde_json::from_str(&format!("{{{edit}}}")).unwrap();
        for (k, v) in patch.as_object().unwrap() {
            recording[k] = v.clone();
        }
        let path = dir.join(format!("{}.json", field.replace(['[', ']', '.'], "_")));
        std::fs::write(&path, recording.to_string()).unwrap();
        let value = json_error(&["replay", path.to_str().unwrap()]);
        assert_eq!(value["error"]["code"], "RECORDING_INVALID", "{value}");
        assert_eq!(value["error"]["context"]["field"], field, "{value}");
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// Regression test for hiker P10: piping a CLI command into a reader that
/// closes early (`engine test ... | head`) must exit quietly with no stderr
/// output rather than panicking into `INTERNAL_PANIC` ("Broken pipe").
#[test]
fn closed_stdout_exits_quietly_without_panicking() {
    for args in [
        &["test", "--scenario", "basic", "--ticks", "5"][..],
        &[
            "test",
            "--scenario",
            "basic",
            "--ticks",
            "5",
            "--format",
            "json",
        ][..],
        &["inspect", "--scenario", "basic", "--ticks", "5"][..],
        &["run", "tests/fixtures/scenes/basic.toml", "--ticks", "5"][..],
        &["--help"][..],
    ] {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let output = std::process::Command::new(env!("CARGO_BIN_EXE_engine-testbed"))
            .args(args)
            .stdout(std::process::Stdio::from(writer))
            .stderr(std::process::Stdio::piped())
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "`engine-testbed {}` failed on closed stdout ({:?}): {stderr}",
            args.join(" "),
            output.status,
        );
        assert!(
            stderr.is_empty(),
            "`engine-testbed {}` printed to stderr on closed stdout: {stderr}",
            args.join(" "),
        );
    }
}
