//! Windowed smoke test, ignored by default like the other games': it needs a
//! real windowing backend. Run with `xvfb-run cargo test -p lake -- --ignored`.
//! Its assets are committed, so it needs nothing fetched.

use assert_cmd::Command;

#[test]
#[ignore]
fn exits_cleanly_after_max_ticks() {
    Command::cargo_bin("lake")
        .unwrap()
        .args(["--max-ticks", "30"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .assert()
        .success();
}
