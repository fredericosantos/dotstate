//! CLI integration tests for `dotstate packages` profile targeting.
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
        .with_profile("other")
        .with_activated_profile("default")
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

/// `check` and `install` only run for the active profile (their results would
/// be wrong for a profile meant for another machine), so refusing another
/// profile must be an error, not a silent exit 0.
#[test]
fn check_and_install_refuse_other_profiles_with_an_error() -> Result<()> {
    let env = env()?;

    let (ok, out) = run(&env, &["packages", "check", "--profile", "other"]);
    assert!(
        !ok,
        "packages check --profile <other> must exit non-zero: {out}"
    );
    assert!(out.contains("Cannot check installation status"), "{out}");

    let (ok, out) = run(&env, &["packages", "install", "--profile", "other"]);
    assert!(
        !ok,
        "packages install --profile <other> must exit non-zero: {out}"
    );
    assert!(out.contains("Cannot install packages"), "{out}");

    Ok(())
}

/// `list` works for any profile — it must stay unaffected by the refusal.
#[test]
fn list_still_works_for_other_profiles() -> Result<()> {
    let env = env()?;

    let (ok, out) = run(&env, &["packages", "list", "--profile", "other"]);
    assert!(ok, "{out}");
    assert!(
        out.contains("No packages configured for profile 'other'"),
        "{out}"
    );

    Ok(())
}
