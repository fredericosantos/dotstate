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

#[test]
fn create_symlink_refuses_to_replace_a_directory_when_the_backup_fails() -> Result<()> {
    let env = TestEnv::new()
        .with_profile("p")
        .with_env_override()
        .build()?;

    // The repo holds a folder to link; home holds a real folder at the same
    // path that the link would have to replace. An unreadable file inside
    // the home folder makes the backup's copy_dir_all fail.
    let repo_dir = env.repo_path.join("p").join(".config");
    fs::create_dir_all(&repo_dir)?;
    fs::write(repo_dir.join("app.toml"), "repo config")?;

    let home_dir = env.home_path(".config");
    fs::create_dir_all(&home_dir)?;
    fs::write(home_dir.join("keep.toml"), "user config")?;
    let secret = home_dir.join("secret.toml");
    fs::write(&secret, "user secret")?;

    #[cfg(unix)]
    {
        fs::set_permissions(&secret, fs::Permissions::from_mode(0o000))?;
        if fs::File::open(&secret).is_ok() {
            // Reading a 0o000 file succeeded (running as root?): the
            // failure cannot be injected this way.
            eprintln!("skipping: chmod 0o000 did not block reads");
            return Ok(());
        }
    }

    let mut manager = SymlinkManager::new_with_backup(env.repo_path.clone(), true)?;
    let ops = manager.activate_resolved("p", &resolved(".config", "p"))?;

    assert_eq!(ops.len(), 1);
    assert!(
        matches!(&ops[0].status, OperationStatus::Failed(msg) if msg.contains("backup")),
        "expected the operation to fail on the backup error, got {:?}",
        ops[0].status
    );

    // The directory must still be there: not deleted, not replaced by a
    // link, and its readable sibling untouched.
    #[cfg(unix)]
    fs::set_permissions(&secret, fs::Permissions::from_mode(0o644))?;
    let meta = fs::symlink_metadata(&home_dir)?;
    assert!(
        meta.is_dir() && !meta.is_symlink(),
        "the home directory was replaced even though the backup failed"
    );
    assert_eq!(
        fs::read_to_string(home_dir.join("keep.toml"))?,
        "user config"
    );
    assert_eq!(fs::read_to_string(&secret)?, "user secret");
    Ok(())
}

#[test]
fn create_symlink_refuses_to_displace_a_link_when_the_backup_of_its_file_fails() -> Result<()> {
    let env = TestEnv::new()
        .with_profile("p")
        .with_synced_file("p", ".zshrc", "repo content")
        .with_env_override()
        .build()?;

    // A hand-made link to a real file the user keeps elsewhere: the symlink
    // branch of create_symlink backs up the file behind the link before
    // removing it.
    let original = env.home_path("keep/zshrc-original");
    fs::create_dir_all(original.parent().unwrap())?;
    fs::write(&original, "user original")?;
    let target = env.home_path(".zshrc");
    std::os::unix::fs::symlink(&original, &target)?;

    // Make the backup impossible: the file behind the link is unreadable.
    #[cfg(unix)]
    {
        fs::set_permissions(&original, fs::Permissions::from_mode(0o000))?;
        if fs::File::open(&original).is_ok() {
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

    // The old link must still be there, still pointing at the file.
    #[cfg(unix)]
    fs::set_permissions(&original, fs::Permissions::from_mode(0o644))?;
    assert!(
        target.symlink_metadata().unwrap().is_symlink(),
        "the symlink was removed even though the backup failed"
    );
    assert_eq!(fs::read_link(&target)?, original);
    assert_eq!(fs::read_to_string(&original)?, "user original");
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

// ============================================================================
// Finding 3: renaming an inactive profile must update links it owns
// ============================================================================

#[test]
fn renaming_an_inactive_parent_updates_links_inherited_by_the_active_child() -> Result<()> {
    let env = TestEnv::new()
        .with_profile("macos")
        .with_profile("macbook-pro")
        .with_synced_file("macos", ".vimrc", "parent vimrc")
        .with_env_override()
        .build()?;

    // The child inherits from the parent.
    let mut manifest = env.load_manifest()?;
    manifest
        .profiles
        .iter_mut()
        .find(|p| p.name == "macbook-pro")
        .unwrap()
        .inherits = Some("macos".to_string());
    manifest.save(&env.repo_path)?;

    // Activating the child links the inherited file from the parent's folder.
    dotstate::services::ProfileService::activate_profile(&env.repo_path, "macbook-pro", false)?;
    env.assert_symlink_points_to(".vimrc", &env.profile_file_path("macos", ".vimrc"));

    // Rename the parent while the child is active.
    let new_name = dotstate::services::ProfileService::rename_profile(
        &env.repo_path,
        "macos",
        "macos2",
        false,
    )?;
    assert_eq!(new_name.name, "macos2");
    assert!(
        new_name.symlink_error.is_none(),
        "rename reported a symlink warning: {:?}",
        new_name.symlink_error
    );

    // The inherited link must point into the renamed folder, not dangle.
    env.assert_symlink_points_to(".vimrc", &env.profile_file_path("macos2", ".vimrc"));
    let tracking = env.load_tracking()?;
    let entry = tracking
        .symlinks
        .iter()
        .find(|s| s.target == env.home_path(".vimrc"))
        .expect("link still tracked");
    assert_eq!(entry.source, env.profile_file_path("macos2", ".vimrc"));
    Ok(())
}

// ============================================================================
// Finding 5: a switch with failed links must not report success
// ============================================================================

#[test]
fn switch_rolls_back_when_a_link_fails() -> Result<()> {
    let env = TestEnv::new()
        .with_profile("default")
        .with_profile("work")
        .with_synced_file("default", ".default-file", "default content")
        .with_env_override()
        .build()?;

    // The manifest lists .work-file, but the file is not on disk: activating
    // it will fail with "source does not exist".
    let mut manifest = env.load_manifest()?;
    manifest
        .profiles
        .iter_mut()
        .find(|p| p.name == "work")
        .unwrap()
        .synced_files
        .push(".work-file".to_string());
    manifest.save(&env.repo_path)?;

    // Start on the default profile.
    dotstate::services::ProfileService::activate_profile(&env.repo_path, "default", false)?;
    env.assert_symlink_points_to(
        ".default-file",
        &env.profile_file_path("default", ".default-file"),
    );

    // Switch to work: one of its links cannot be created.
    let result = dotstate::services::ProfileService::switch_profile(
        &env.repo_path,
        "default",
        "work",
        false,
    );
    assert!(
        result.is_err(),
        "a switch with a failed link must not report success"
    );

    // The old profile must be back in place.
    env.assert_symlink_points_to(
        ".default-file",
        &env.profile_file_path("default", ".default-file"),
    );
    Ok(())
}

// ============================================================================
// Finding 6: adopting links must record the active profile
// ============================================================================

#[test]
fn ensuring_adopted_links_records_the_active_profile() -> Result<()> {
    let env = TestEnv::new()
        .with_profile("p")
        .with_common_file(".gitconfig", "common gitconfig")
        .with_synced_file("p", ".gitconfig", "profile gitconfig")
        .with_env_override()
        .build()?;

    // Correct links made by hand, with no tracking and no active profile.
    env.create_symlink_without_tracking(".gitconfig", &env.profile_file_path("p", ".gitconfig"))?;

    // What `dotstate sync` runs after a pull: ensure the profile's files ...
    dotstate::services::ProfileService::ensure_profile_symlinks(&env.repo_path, "p", false)?;

    // ... the correct hand-made links are adopted, and adoption must record
    // the active profile, not only creations.
    let tracking = env.load_tracking()?;
    assert_eq!(
        tracking.active_profile, "p",
        "adopting links left active_profile empty"
    );

    // Then ensure the common files: the profile's override of .gitconfig
    // must survive, which needs the recorded active profile.
    dotstate::services::ProfileService::ensure_common_symlinks(&env.repo_path, false)?;
    env.assert_symlink_points_to(".gitconfig", &env.profile_file_path("p", ".gitconfig"));
    Ok(())
}

// ============================================================================
// Finding 7: doctor --fix re-activation must honour config.backup_enabled
// ============================================================================

#[test]
fn doctor_fix_reactivation_backs_up_when_backups_are_enabled() -> Result<()> {
    let env = TestEnv::new()
        .with_profile("p")
        .with_synced_file("p", ".zshrc", "repo content")
        .with_home_file(".zshrc", "user original")
        .with_env_override()
        .build()?;

    let config = dotstate::config::Config {
        repo_mode: dotstate::config::RepoMode::Local,
        repo_path: env.repo_path.clone(),
        active_profile: "p".to_string(),
        // Config claims activation; tracking is empty, so doctor proposes
        // the "Re-activate profile" fix.
        profile_activated: true,
        backup_enabled: true,
        ..dotstate::config::Config::default()
    };
    let mut doctor = dotstate::utils::doctor::Doctor::new(
        config,
        dotstate::utils::doctor::DoctorOptions {
            fix_mode: true,
            verbose: false,
            json_output: true,
        },
    );
    doctor.run_diagnostics()?;

    // The re-activation replaced the real file at home: the original must
    // have been copied into a backup session first.
    let sessions: Vec<_> =
        fs::read_dir(&env.backup_dir)?.collect::<std::result::Result<Vec<_>, _>>()?;
    assert!(
        !sessions.is_empty(),
        "doctor --fix re-activated without backing up the file it replaced"
    );
    let backup = fs::read_to_string(sessions[0].path().join(".zshrc"))?;
    assert_eq!(backup, "user original");
    Ok(())
}

// ============================================================================
// Finding 19: repo containment must be compared canonically, not lexically
// ============================================================================

#[test]
fn deactivate_removes_a_canonical_form_untracked_common_link_when_the_repo_is_a_symlink(
) -> Result<()> {
    let env = TestEnv::new()
        .with_profile("p")
        .with_common_file(".gitconfig", "common gitconfig")
        .with_env_override()
        .build()?;

    // Reach the repo through a symlink: the manager's repo_path is the link,
    // while the untracked home link stores the canonical (real) target — the
    // situation when the link was made while the repo was addressed by its
    // real path. A lexical starts_with call would say "not ours" and skip it.
    let repo_link = env.repo_path.parent().unwrap().join("repo-link");
    std::os::unix::fs::symlink(&env.repo_path, &repo_link)?;

    let real_repo = fs::canonicalize(&env.repo_path)?;
    let home_link = env.home_path(".gitconfig");
    std::os::unix::fs::symlink(real_repo.join("common/.gitconfig"), &home_link)?;

    let mut manager =
        SymlinkManager::new_with_config_dir(repo_link, false, env.config_dir.join("fresh-config"))?;
    let operations = manager.deactivate_profile_with_restore("p", true)?;

    assert!(
        operations
            .iter()
            .any(|op| op.target == home_link && matches!(op.status, OperationStatus::Success)),
        "untracked common link was not removed: {operations:?}"
    );
    env.assert_home_regular_file(".gitconfig");
    let content = env
        .home_file_content(".gitconfig")
        .ok_or_else(|| anyhow::anyhow!("home file missing after restore"))?;
    assert_eq!(content, "common gitconfig");
    Ok(())
}
