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
