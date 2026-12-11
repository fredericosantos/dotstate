//! Regression tests for `GitManager::clone_or_open`.
//!
//! The storage repo holds the targets of the user's live config symlinks, so
//! a failed fresh clone must never destroy the directory that was already
//! there. Each test uses a local bare repository as the remote where a real
//! clone is needed; failures use an unreachable URL so no network is touched.

use anyhow::Result;
use dotstate::git::GitManager;
use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::TempDir;

/// A remote that cannot be cloned, with no network access at all (a socket,
/// even to loopback, makes an outbound firewall prompt for every rebuilt
/// test binary).
const UNREACHABLE_URL: &str = "file:///nonexistent/dotstate-test/nope.git";

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("git should run");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// Creates a bare remote with one commit on `main` containing `file=content`.
fn bare_remote_named(
    base: &Path,
    name: &str,
    file: &str,
    content: &str,
) -> Result<std::path::PathBuf> {
    let remote = base.join(name);
    fs::create_dir_all(&remote)?;
    git(&remote, &["init", "--bare", "-b", "main"]);

    let seed = base.join(format!("{name}-seed"));
    git(
        base,
        &["clone", remote.to_str().unwrap(), &format!("{name}-seed")],
    );
    git(&seed, &["config", "user.name", "Test"]);
    git(&seed, &["config", "user.email", "test@example.com"]);
    git(&seed, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    fs::write(seed.join(file), content)?;
    git(&seed, &["add", "."]);
    git(&seed, &["commit", "-m", "remote commit"]);
    git(&seed, &["push", "-u", "origin", "main"]);
    Ok(remote)
}

/// Creates an empty bare remote (no commits) on `main`.
fn empty_bare_remote(base: &Path, name: &str) -> Result<std::path::PathBuf> {
    let remote = base.join(name);
    fs::create_dir_all(&remote)?;
    git(&remote, &["init", "--bare", "-b", "main"]);
    Ok(remote)
}

/// Creates a bare remote with one commit on `main`.
fn bare_remote(base: &Path) -> Result<std::path::PathBuf> {
    bare_remote_named(base, "remote.git", "from-remote.txt", "remote content\n")
}

/// Creates a clean repo at `path` whose origin points at `url`.
fn repo_with_origin(path: &Path, url: &str) -> Result<()> {
    fs::create_dir_all(path)?;
    let mgr = GitManager::open_or_init(path)?;
    fs::write(path.join("existing.txt"), "existing content\n")?;
    mgr.commit_all("existing commit")?;
    mgr.repo().remote("origin", url)?;
    Ok(())
}

fn origin_url(path: &Path) -> Option<String> {
    let out = Command::new("git")
        .args(["remote", "get-url", "origin"])
        .current_dir(path)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// A failed fresh clone must not delete the existing repo: the old directory,
/// its commit and its remote must all survive.
#[test]
fn failed_clone_keeps_existing_repo() -> Result<()> {
    let tmp = TempDir::new()?;
    let path = tmp.path().join("storage");
    repo_with_origin(&path, "https://github.com/old/old.git")?;

    let result = GitManager::clone_or_open(UNREACHABLE_URL, &path, None);

    assert!(
        result.is_err(),
        "clone should fail against an unreachable URL"
    );
    assert!(
        path.exists(),
        "the existing repo directory must survive a failed clone"
    );
    assert_eq!(
        fs::read_to_string(path.join("existing.txt"))?,
        "existing content\n",
        "the existing working tree must survive a failed clone"
    );
    assert_eq!(
        origin_url(&path).as_deref(),
        Some("https://github.com/old/old.git"),
        "the existing remote must survive a failed clone"
    );
    Ok(())
}

/// A repo with uncommitted changes must never be replaced, even when the
/// fresh clone would succeed.
#[test]
fn dirty_repo_is_not_replaced_even_if_clone_would_succeed() -> Result<()> {
    let tmp = TempDir::new()?;
    let remote = bare_remote(tmp.path())?;
    let path = tmp.path().join("storage");
    repo_with_origin(&path, "https://github.com/old/old.git")?;
    // Uncommitted work in the existing repo.
    fs::write(path.join("existing.txt"), "uncommitted work\n")?;

    let result = GitManager::clone_or_open(remote.to_str().unwrap(), &path, None);

    assert!(result.is_err(), "setup must refuse to replace a dirty repo");
    assert_eq!(
        fs::read_to_string(path.join("existing.txt"))?,
        "uncommitted work\n",
        "uncommitted work must survive"
    );
    assert_eq!(
        origin_url(&path).as_deref(),
        Some("https://github.com/old/old.git"),
        "the remote must not be changed on a refused replacement"
    );
    Ok(())
}

/// When the clone succeeds and the old repo holds no work that exists on no
/// remote, the fresh clone replaces it and the new remote is in place.
#[test]
fn successful_clone_swaps_in_fresh_repo() -> Result<()> {
    let tmp = TempDir::new()?;
    // Old origin (empty remote A) and the newly requested repo (remote B).
    let remote_a = empty_bare_remote(tmp.path(), "remote-a.git")?;
    // Existing repo at `path`, fully pushed to remote A -> safe to replace.
    let path = tmp.path().join("storage");
    fs::create_dir_all(&path)?;
    let mgr = GitManager::open_or_init(&path)?;
    fs::write(path.join("existing.txt"), "existing content\n")?;
    mgr.commit_all("existing commit")?;
    mgr.repo().remote("origin", remote_a.to_str().unwrap())?;
    mgr.push("origin", "main", None)?;

    let remote_b = bare_remote_named(
        tmp.path(),
        "remote-b.git",
        "from-remote.txt",
        "remote content\n",
    )?;

    let (_, was_existing, _) = GitManager::clone_or_open(remote_b.to_str().unwrap(), &path, None)?;

    assert!(!was_existing, "a replaced repo is not 'existing'");
    assert!(path.join(".git").exists());
    assert!(
        path.join("from-remote.txt").exists(),
        "the fresh clone's content must be in place"
    );
    assert!(
        !path.join("existing.txt").exists(),
        "old content must be gone"
    );
    assert_eq!(
        origin_url(&path).as_deref(),
        Some(remote_b.to_str().unwrap()),
        "origin must point at the newly requested remote"
    );
    // The staging directory is gone; the replaced repo is kept as a backup
    // (never deleted — see `successful_clone_keeps_replaced_directory`).
    let staging: Vec<_> = fs::read_dir(tmp.path())?
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(".dotstate-clone-"))
        .collect();
    assert!(staging.is_empty(), "staging leftovers: {staging:?}");
    let backups: Vec<_> = fs::read_dir(tmp.path())?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .map(|n| n.to_string_lossy().starts_with(".dotstate-replaced-"))
                .unwrap_or(false)
        })
        .collect();
    assert_eq!(
        backups.len(),
        1,
        "the replaced repo must be kept: {backups:?}"
    );
    assert!(
        backups[0].join("existing.txt").exists() && backups[0].join(".git").exists(),
        "the backup must hold the old repo, commit included"
    );
    Ok(())
}

/// A documented state: the repo at the configured path has an SSH origin for
/// the same repository. Setup must reuse it instead of replacing it with an
/// HTTPS clone.
#[test]
fn ssh_origin_for_same_repo_is_reused() -> Result<()> {
    let tmp = TempDir::new()?;
    let path = tmp.path().join("storage");
    repo_with_origin(&path, "git@github.com:user/repo.git")?;

    let (_, was_existing, _) =
        GitManager::clone_or_open("https://github.com/user/repo.git", &path, None)?;

    assert!(
        was_existing,
        "an SSH origin for the same repo must be reused"
    );
    assert_eq!(
        origin_url(&path).as_deref(),
        Some("git@github.com:user/repo.git"),
        "reusing must not rewrite the user's SSH remote"
    );
    Ok(())
}

/// A repo with commits that exist on no remote must not be replaced: the
/// commits would be lost.
#[test]
fn repo_with_local_only_commits_is_not_replaced() -> Result<()> {
    let tmp = TempDir::new()?;
    let remote = bare_remote(tmp.path())?;
    let path = tmp.path().join("storage");
    // A repo with commits but no origin remote at all.
    fs::create_dir_all(&path)?;
    let mgr = GitManager::open_or_init(&path)?;
    fs::write(path.join("local-only.txt"), "only here\n")?;
    mgr.commit_all("local only commit")?;

    let result = GitManager::clone_or_open(remote.to_str().unwrap(), &path, None);

    assert!(
        result.is_err(),
        "must refuse to replace a repo with local-only commits"
    );
    assert!(path.join(".git").exists(), "the repo must survive");
    assert_eq!(
        fs::read_to_string(path.join("local-only.txt"))?,
        "only here\n",
        "the local-only commit's content must survive"
    );
    Ok(())
}

/// A repo whose branch is ahead of its own remote must not be replaced.
#[test]
fn repo_with_unpushed_commits_is_not_replaced() -> Result<()> {
    let tmp = TempDir::new()?;
    let remote_a = bare_remote(tmp.path())?;
    let remote_b = bare_remote_named(tmp.path(), "remote-b.git", "b.txt", "b\n")?;

    // Clone of remote A, pushed (tracking ref current), then one extra
    // local commit that was never pushed.
    let path = tmp.path().join("storage");
    git(
        tmp.path(),
        &["clone", remote_a.to_str().unwrap(), "storage"],
    );
    git(&path, &["config", "user.name", "Test"]);
    git(&path, &["config", "user.email", "test@example.com"]);
    fs::write(path.join("unpushed.txt"), "never pushed\n")?;
    git(&path, &["add", "."]);
    git(&path, &["commit", "-m", "unpushed"]);

    let result = GitManager::clone_or_open(remote_b.to_str().unwrap(), &path, None);

    assert!(
        result.is_err(),
        "must refuse to replace a repo with unpushed commits"
    );
    assert_eq!(
        fs::read_to_string(path.join("unpushed.txt"))?,
        "never pushed\n",
        "the unpushed commit's content must survive"
    );
    Ok(())
}

/// A plain (non-repo) directory at the target path is replaced only after a
/// verified clone; a failed clone leaves it untouched.
#[test]
fn non_repo_directory_survives_failed_clone() -> Result<()> {
    let tmp = TempDir::new()?;
    let path = tmp.path().join("storage");
    fs::create_dir_all(&path)?;
    fs::write(path.join("user-file.txt"), "precious\n")?;

    let result = GitManager::clone_or_open(UNREACHABLE_URL, &path, None);

    assert!(result.is_err());
    assert!(
        path.exists(),
        "a failed clone must not delete a plain directory"
    );
    assert_eq!(
        fs::read_to_string(path.join("user-file.txt"))?,
        "precious\n"
    );
    Ok(())
}

/// A successful replacement must never delete the old contents: the swap is
/// reached without any safety check for a damaged repo or a non-repo
/// directory, and even the checked branch cannot see ignored files, stashes,
/// detached HEADs or unpushed commits on other branches. The moved-aside
/// directory is kept as a sibling `.dotstate-replaced-*` backup and reported.
#[test]
fn successful_clone_keeps_replaced_directory() -> Result<()> {
    let tmp = TempDir::new()?;
    let remote = bare_remote(tmp.path())?;
    let path = tmp.path().join("storage");
    // A non-git directory with user files at the target path.
    fs::create_dir_all(&path)?;
    fs::write(path.join("notes.txt"), "precious notes\n")?;

    let outcome = GitManager::clone_or_open(remote.to_str().unwrap(), &path, None);
    assert!(outcome.is_ok(), "the clone must succeed");

    // The fresh clone is in place.
    assert!(path.join(".git").exists(), "the clone must be at the path");
    assert!(
        path.join("from-remote.txt").exists(),
        "the cloned content must be in place"
    );

    // The old directory survives as a sibling backup holding the user's file.
    let backups: Vec<_> = fs::read_dir(tmp.path())?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .map(|n| n.to_string_lossy().starts_with(".dotstate-replaced-"))
                .unwrap_or(false)
        })
        .collect();
    assert_eq!(
        backups.len(),
        1,
        "exactly one backup directory must be kept: {backups:?}"
    );
    assert_eq!(
        fs::read_to_string(backups[0].join("notes.txt"))?,
        "precious notes\n",
        "the user's files must survive in the backup"
    );
    Ok(())
}
