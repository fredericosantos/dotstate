//! CLI integration tests for `dotstate deactivate`.
//!
//! Spawns the real binary with every directory pointed at the test's temp dir
//! (same isolation as `cli_files_layers.rs`).

mod common;

use anyhow::Result;
use common::TestEnv;
use std::process::{Command, Stdio};

fn env() -> Result<TestEnv> {
    TestEnv::new()
        .with_profile("default")
        .with_activated_profile("default")
        .with_synced_file("default", ".tst1/a.txt", "hi")
        .with_git()
        .build()
}

/// Run the binary; returns (success, stdout + stderr).
fn run(env: &TestEnv, args: &[&str]) -> (bool, String) {
    let base = env.config_dir.parent().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_dotstate"))
        .args(args)
        .current_dir(&env.home_dir)
        .env("DOTSTATE_TEST_HOME", &env.home_dir)
        .env("DOTSTATE_TEST_CONFIG_DIR", &env.config_dir)
        .env("DOTSTATE_TEST_BACKUP_DIR", &env.backup_dir)
        .env("HOME", &env.home_dir)
        .env("XDG_CONFIG_HOME", base.join("xdg-config"))
        .env("XDG_CACHE_HOME", base.join("cache"))
        .env("XDG_DATA_HOME", base.join("xdg-data"))
        .env("NO_COLOR", "1")
        .env_remove("DOTSTATE_GITHUB_TOKEN")
        .stdin(Stdio::null())
        .output()
        .expect("failed to spawn dotstate binary");
    (
        out.status.success(),
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
    )
}

/// The stored copy and every backup are gone, so removing the symlink cannot
/// put a real file back. Deactivate must report that as a failure instead of
/// claiming the files were restored.
#[test]
fn deactivate_fails_when_a_file_cannot_be_restored() -> Result<()> {
    let env = env()?;
    let file = ".tst1/a.txt";

    // Simulate the data-loss state: the repo copy is missing and the tracked
    // symlink has no backup (TestEnv tracks synced files with `backup: None`).
    std::fs::remove_file(env.profile_file_path("default", file))?;

    let (ok, out) = run(&env, &["deactivate"]);
    assert!(
        !ok,
        "deactivate must exit non-zero when a restore fails: {out}"
    );
    assert!(
        !out.contains("Successfully deactivated"),
        "deactivate must not claim success when a restore failed: {out}"
    );
    assert!(
        out.contains("could not be restored"),
        "deactivate must name the file it could not restore: {out}"
    );
    // The symlink is gone and nothing replaced it.
    assert!(!env.home_file_exists(file));
    Ok(())
}

/// Regression guard: when the repo copy exists, deactivate restores it and
/// reports success.
#[test]
fn deactivate_restores_files_and_reports_success() -> Result<()> {
    let env = env()?;
    let file = ".tst1/a.txt";

    let (ok, out) = run(&env, &["deactivate"]);
    assert!(ok, "{out}");
    assert!(out.contains("Successfully deactivated"), "{out}");
    assert!(out.contains("1 files restored"), "{out}");
    env.assert_home_regular_file(file);
    assert_eq!(env.home_file_content(file).as_deref(), Some("hi"));
    Ok(())
}

/// A tracked symlink whose home link is already gone is Skipped, not restored.
/// The totals must not count it as a restored file.
#[test]
fn deactivate_reports_skipped_links_separately() -> Result<()> {
    let env = env()?;
    let file = ".tst1/a.txt";

    // Remove the home link but keep the tracking entry: deactivation will
    // skip it instead of restoring anything.
    std::fs::remove_file(env.home_path(file))?;

    let (ok, out) = run(&env, &["deactivate"]);
    assert!(ok, "{out}");
    assert!(
        out.contains("0 files restored"),
        "nothing was restored: {out}"
    );
    assert!(
        out.contains("already gone or not managed"),
        "the skipped link must be reported separately: {out}"
    );
    Ok(())
}
