//! Windowed smoke test, ignored by default like the other games': it needs
//! a real windowing backend and the fetched store. Run with
//! `cargo nextest run -p hiker --run-ignored only --test play` after
//! building the store (see assets-src/rocketbox.toml and ROADMAP.md).

use assert_cmd::Command;

#[test]
#[ignore]
fn exits_cleanly_after_max_ticks() {
    Command::cargo_bin("hiker")
        .unwrap()
        .args(["--max-ticks", "30"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .assert()
        .success();
}
