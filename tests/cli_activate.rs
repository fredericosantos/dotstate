//! CLI integration tests for `dotstate activate`.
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

/// The documented repair scenario (skill.md: a machine with the storage repo
/// but no live links): the config flag says activated while the symlink is
/// gone. `activate` must recreate the link, not trust the flag.
#[test]
fn activate_recreates_missing_symlinks_when_flag_is_stale() -> Result<()> {
    let env = env()?;
    let file = ".tst1/a.txt";

    // Remove the home symlink but keep `profile_activated = true` in the
    // config: the stale-flag state that used to make activate a no-op.
    std::fs::remove_file(env.home_path(file))?;

    let (ok, out) = run(&env, &["activate"]);
    assert!(ok, "{out}");
    env.assert_symlink_points_to(file, &env.profile_file_path("default", file));
    assert_eq!(env.home_file_content(file).as_deref(), Some("hi"));
    Ok(())
}

/// Running activate again on a healthy machine must stay a safe no-op.
#[test]
fn activate_on_healthy_machine_keeps_links() -> Result<()> {
    let env = env()?;
    let file = ".tst1/a.txt";

    let (ok, out) = run(&env, &["activate"]);
    assert!(ok, "{out}");
    env.assert_symlink_points_to(file, &env.profile_file_path("default", file));
    Ok(())
}

/// Every link already exists and points correctly, so nothing is created.
/// The totals must say so instead of counting the Skipped operations as
/// created symlinks.
#[test]
fn activate_does_not_count_existing_links_as_created() -> Result<()> {
    let env = env()?;

    let (ok, out) = run(&env, &["activate"]);
    assert!(ok, "{out}");
    assert!(
        out.contains("0 symlinks created"),
        "no link was created, so none may be counted: {out}"
    );
    assert!(
        out.contains("1 symlinks were already in place"),
        "the existing link must be reported as skipped: {out}"
    );
    Ok(())
}
