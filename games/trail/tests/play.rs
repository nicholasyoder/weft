//! Windowed smoke test, ignored by default like the other games': it needs
//! a real windowing backend and the fetched store. Run with
//! `cargo nextest run -p trail --run-ignored only --test play` after
//! fetching assets and generating the hillside (see
//! assets-src/polyhaven.toml). Each frame of the full woodland takes
//! ~0.4 s on an RX 9060 XT (P5), so 30 ticks is a few seconds.

use assert_cmd::Command;

#[test]
#[ignore]
fn exits_cleanly_after_max_ticks() {
    Command::cargo_bin("trail")
        .unwrap()
        .args(["--max-ticks", "30"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .assert()
        .success();
}
