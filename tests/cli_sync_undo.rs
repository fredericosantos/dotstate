//! Regression tests for the CLI sync failure path.
//!
//! `GitService::sync` (TUI) undoes its commit when pull or push fails, as
//! CHANGELOG.md promises ("commit is automatically undone on push failure to
//! preserve staged changes"). The CLI must do the same: after a failed
//! pull/push the commit it made must be gone, and the user's changes must
//! still be present.
//!
//! Spawns the real binary with every directory pointed at the test's temp
//! dir (same isolation as `cli_files_layers.rs`). The remote is a local bare
//! repository; no network is touched.

mod common;

use anyhow::Result;
use common::TestEnv;
use std::path::Path;
use std::process::{Command, Stdio};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git should run");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn commit_count(repo: &Path) -> usize {
    git(repo, &["rev-list", "--count", "HEAD"]).parse().unwrap()
}

/// Run `dotstate sync`; returns (success, stdout + stderr).
fn run_sync(env: &TestEnv) -> (bool, String) {
    let base = env.config_dir.parent().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_dotstate"))
        .args(["sync"])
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

/// Sync without an `origin` remote must refuse up front, instead of
/// committing the changes and failing at pull with "Remote 'origin' not
/// found".
#[test]
fn cli_sync_refuses_without_origin_remote() -> Result<()> {
    let env = TestEnv::new()
        .with_profile("default")
        .with_activated_profile("default")
        .with_synced_file("default", ".testrc", "original\n")
        .with_git()
        .build()?;

    // Repo with no origin remote and an uncommitted change.
    std::fs::write(env.repo_file_path("default/.new.txt"), "new\n")?;

    let (success, output) = run_sync(&env);

    assert!(
        !success,
        "sync must refuse without an origin remote: {output}"
    );
    assert!(
        output.contains("No 'origin' remote"),
        "sync must report the misconfigured repo up front, not fail \
         mid-sync after committing: {output}"
    );

    // No commit may have been created.
    let head = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(&env.repo_path)
        .output()
        .expect("git should run");
    assert!(
        !head.status.success(),
        "sync must not commit when the origin remote is missing"
    );
    Ok(())
}

/// A missing repo path must not be initialised into a stray empty repo:
/// sync refuses instead (matching `GitService::sync`).
#[test]
fn cli_sync_refuses_when_repo_path_is_missing() -> Result<()> {
    let env = TestEnv::new()
        .with_profile("default")
        .with_activated_profile("default")
        .with_synced_file("default", ".testrc", "original\n")
        .with_git()
        .build()?;

    // GitHub mode passes `is_repo_configured` without a repo directory
    // (it only checks `github.is_some()`), which is how the stray-repo
    // bug reached `open_or_init`.
    let mut config = env.load_config()?;
    config.repo_mode = dotstate::config::RepoMode::GitHub;
    config.github = Some(dotstate::config::GitHubConfig {
        owner: "user".to_string(),
        repo: "repo".to_string(),
        token: Some("ghp_test".to_string()),
    });
    env.save_config(&config)?;

    // The configured repo directory does not exist.
    std::fs::remove_dir_all(&env.repo_path)?;
    assert!(!env.repo_path.exists());

    let (success, output) = run_sync(&env);

    assert!(!success, "sync must refuse: {output}");
    assert!(
        output.contains("Repository not found"),
        "the error must say the repository is missing: {output}"
    );
    assert!(
        !env.repo_path.exists(),
        "sync must not initialise a stray repo at the configured path"
    );
    Ok(())
}

/// A conflicting remote commit must fail the sync, and the commit the CLI
/// made for the local change must be undone (changes stay present).
#[test]
fn cli_sync_undoes_its_commit_when_pull_fails() -> Result<()> {
    let env = TestEnv::new()
        .with_profile("default")
        .with_activated_profile("default")
        .with_synced_file("default", ".testrc", "original\n")
        .with_git()
        .build()?;

    let repo = &env.repo_path;
    git(repo, &["config", "user.name", "Test"]);
    git(repo, &["config", "user.email", "test@example.com"]);
    let branch = git(repo, &["symbolic-ref", "--short", "HEAD"]);

    // Commit the initial state and push it to a bare remote.
    let remote = env.home_path("remote.git");
    std::fs::create_dir_all(&remote)?;
    git(&remote, &["init", "--bare", "-b", "main"]);
    git(repo, &["remote", "add", "origin", remote.to_str().unwrap()]);
    git(repo, &["add", "."]);
    git(repo, &["commit", "-m", "initial"]);
    git(repo, &["push", "-u", "origin", &branch]);

    // Another machine pushes a conflicting edit to the same file.
    let other = env.home_path("other");
    git(&env.home_dir, &["clone", remote.to_str().unwrap(), "other"]);
    git(&other, &["config", "user.name", "Other"]);
    git(&other, &["config", "user.email", "other@example.com"]);
    std::fs::write(other.join("default").join(".testrc"), "remote edit\n")?;
    git(&other, &["commit", "-am", "remote edit"]);
    git(&other, &["push", "origin", &branch]);

    // Local uncommitted edit to the same file.
    std::fs::write(env.profile_file_path("default", ".testrc"), "local edit\n")?;

    // When: the CLI sync runs.
    let (success, output) = run_sync(&env);

    // Then: it fails ...
    assert!(!success, "a conflicting pull must fail the sync: {output}");

    // ... and the commit it made is undone: HEAD is back at the pushed
    // commit, with no rebase state left behind.
    assert_eq!(
        commit_count(repo),
        1,
        "the sync commit must be undone after a failed pull: {output}"
    );
    assert_eq!(
        git(repo, &["symbolic-ref", "--short", "HEAD"]),
        branch,
        "HEAD must stay attached to the branch"
    );
    assert!(
        !repo.join(".git/rebase-merge").exists() && !repo.join(".git/rebase-apply").exists(),
        "no rebase state may remain"
    );

    // The user's change is still there (staged, ready to retry).
    assert_eq!(
        std::fs::read_to_string(env.profile_file_path("default", ".testrc"))?,
        "local edit\n",
        "the local change must survive the undone commit"
    );
    Ok(())
}
