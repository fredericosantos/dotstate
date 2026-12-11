//! CLI integration tests for `dotstate repository`.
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

/// skill.md tells agents: "if `dotstate repository` shows no configured
/// repository, tell the user to run `dotstate`". The command must actually
/// produce that signal instead of printing the default path unconditionally.
#[test]
fn repository_reports_when_none_is_configured() -> Result<()> {
    // Local mode without a .git in the storage path: not configured.
    let env = TestEnv::new().with_profile("default").build()?;

    let (ok, out) = run(&env, &["repository"]);
    assert!(
        !ok,
        "repository must exit non-zero when no repository is configured: {out}"
    );
    assert!(out.contains("not configured"), "{out}");
    Ok(())
}

/// A configured repository still prints its location and exits 0.
#[test]
fn repository_prints_location_when_configured() -> Result<()> {
    let env = TestEnv::new()
        .with_profile("default")
        .with_git()
        .build()?;

    let (ok, out) = run(&env, &["repository"]);
    assert!(ok, "{out}");
    assert!(
        out.contains(&env.repo_path.display().to_string()),
        "repository must print the storage repo path: {out}"
    );
    Ok(())
}
