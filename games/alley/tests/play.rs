//! Windowed smoke test, ignored by default like the campsite's: it needs a
//! real windowing backend. Run with `xvfb-run cargo test -p alley -- --ignored`
//! after fetching assets (see assets-src/polyhaven.toml).

use assert_cmd::Command;

#[test]
#[ignore]
fn exits_cleanly_after_max_ticks() {
    Command::cargo_bin("alley")
        .unwrap()
        .args(["--max-ticks", "30"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .assert()
        .success();
}
