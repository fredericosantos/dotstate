//! Regression tests for symlink manager and tracking fixes (review area 2).
//!
//! Uses `TestEnv` with env overrides; the builder's env mutex serializes the
//! tests that mutate `DOTSTATE_TEST_*`.

mod common;

use anyhow::Result;
use common::TestEnv;
use dotstate::utils::profile_manifest::ResolvedFile;
use dotstate::utils::symlink_manager::{OperationStatus, SymlinkManager};
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

fn resolved(path: &str, profile: &str) -> Vec<ResolvedFile> {
    vec![ResolvedFile {
        relative_path: path.to_string(),
        source_profile: profile.to_string(),
    }]
}

// ============================================================================
// Finding 1: a failed backup must not be followed by deleting the file
// ============================================================================

#[test]
fn create_symlink_refuses_to_replace_a_file_when_the_backup_fails() -> Result<()> {
    let env = TestEnv::new()
        .with_profile("p")
        .with_synced_file("p", ".zshrc", "repo content")
        .with_home_file(".zshrc", "user original")
        .with_env_override()
        .build()?;

    let target = env.home_path(".zshrc");

    // Make the backup impossible: the file DotState must copy before
    // replacing it is unreadable.
    #[cfg(unix)]
    {
        fs::set_permissions(&target, fs::Permissions::from_mode(0o000))?;
        if fs::File::open(&target).is_ok() {
            // Reading a 0o000 file succeeded (running as root?): the
            // failure cannot be injected this way.
            eprintln!("skipping: chmod 0o000 did not block reads");
            return Ok(());
        }
    }

    let mut manager = SymlinkManager::new_with_backup(env.repo_path.clone(), true)?;
    let ops = manager.activate_resolved("p", &resolved(".zshrc", "p"))?;

    assert_eq!(ops.len(), 1);
    assert!(
        matches!(&ops[0].status, OperationStatus::Failed(msg) if msg.contains("backup")),
        "expected the operation to fail on the backup error, got {:?}",
        ops[0].status
    );

    // The user's file must still be there, untouched.
    #[cfg(unix)]
    fs::set_permissions(&target, fs::Permissions::from_mode(0o644))?;
    assert!(
        !target.symlink_metadata().unwrap().is_symlink(),
        "the original file was replaced even though the backup failed"
    );
    assert_eq!(fs::read_to_string(&target)?, "user original");
    Ok(())
}

// ============================================================================
// Finding 2: renaming the active profile must not destroy the backed-up original
// ============================================================================

#[test]
fn renaming_an_active_profile_re_backs_up_the_restored_original() -> Result<()> {
    let env = TestEnv::new()
        .with_profile("p")
        .with_synced_file("p", ".zshrc", "repo v1")
        .with_home_file(".zshrc", "user original")
        .with_env_override()
        .build()?;

    // Activate with backups: the original at home is copied into the backup
    // session and the tracking entry records that backup.
    dotstate::services::ProfileService::activate_profile(&env.repo_path, "p", true)?;

    let tracking = env.load_tracking()?;
    let entry = tracking
        .symlinks
        .iter()
        .find(|s| s.target == env.home_path(".zshrc"))
        .expect("link tracked");
    let backup = entry.backup.clone().expect("backup path recorded");
    assert_eq!(fs::read_to_string(&backup)?, "user original");

    // The service renames the repo folder first, then updates the symlinks.
    fs::rename(env.profile_path("p"), env.profile_path("p2"))?;
    let mut manager = SymlinkManager::new_with_backup(env.repo_path.clone(), true)?;
    manager.rename_profile("p", "p2")?;

    // The link now points into the renamed folder ...
    env.assert_symlink_points_to(".zshrc", &env.profile_file_path("p2", ".zshrc"));

    // ... and the user's original was re-backed-up before the replacement,
    // with the new backup path recorded in tracking.
    let tracking = env.load_tracking()?;
    let entry = tracking
        .symlinks
        .iter()
        .find(|s| s.target == env.home_path(".zshrc"))
        .expect("link still tracked");
    let backup = entry.backup.clone().expect("backup path recorded");
    assert!(
        backup.exists(),
        "tracking points at a backup that no longer exists: {backup:?}"
    );
    assert_eq!(fs::read_to_string(&backup)?, "user original");
    Ok(())
}

// ============================================================================
// Finding 8: rename must not rewrite tracking for a link that was not created
// ============================================================================

#[test]
fn renaming_a_profile_drops_tracking_when_the_new_link_cannot_be_created() -> Result<()> {
    let env = TestEnv::new()
        .with_profile("p")
        .with_env_override()
        .build()?;

    // A tracked link whose source file does not exist (stale tracking).
    let source = env.profile_file_path("p", ".zshrc");
    env.create_symlink_without_tracking(".zshrc", &source)?;
    env.add_tracking_without_symlink(".zshrc", &source)?;

    // The service renames the folder before updating the symlinks.
    fs::rename(env.profile_path("p"), env.profile_path("p2"))?;
    let mut manager = SymlinkManager::new_with_backup(env.repo_path.clone(), false)?;
    manager.rename_profile("p", "p2")?;

    // The new source does not exist, so no new link was created: tracking
    // must not claim one.
    let tracking = env.load_tracking()?;
    assert!(
        tracking
            .symlinks
            .iter()
            .all(|s| s.target != env.home_path(".zshrc")),
        "tracking claims a link that was never created: {:?}",
        tracking.symlinks
    );
    Ok(())
}
