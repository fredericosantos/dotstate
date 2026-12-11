//! CLI integration tests for `dotstate list`.
//!
//! Spawns the real binary with every directory pointed at the test's temp dir
//! (same isolation as `cli_files_layers.rs`).

mod common;

use anyhow::Result;
use common::TestEnv;
use std::process::{Command, Stdio};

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

/// skill.md lists `dotstate list` under "Inspect state" with no precondition,
/// and listing only reads the manifest — it must work after `deactivate`
/// instead of demanding `activate` (which would undo the deactivation).
#[test]
fn list_works_when_the_profile_is_deactivated() -> Result<()> {
    let env = TestEnv::new()
        .with_profile("default")
        .with_selected_profile("default") // profile set, profile_activated = false
        .with_synced_file("default", ".tst1/a.txt", "hi")
        .with_git()
        .build()?;

    let (ok, out) = run(&env, &["list"]);
    assert!(ok, "list must not require an activated profile: {out}");
    assert!(out.contains(".tst1/a.txt"), "{out}");
    Ok(())
}

/// The verbose variant works in the same state.
#[test]
fn list_verbose_works_when_the_profile_is_deactivated() -> Result<()> {
    let env = TestEnv::new()
        .with_profile("default")
        .with_selected_profile("default")
        .with_synced_file("default", ".tst1/a.txt", "hi")
        .with_git()
        .build()?;

    let (ok, out) = run(&env, &["list", "--verbose"]);
    assert!(ok, "{out}");
    assert!(out.contains(".tst1/a.txt"), "{out}");
    Ok(())
}
