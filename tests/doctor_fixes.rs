//! Tests for `dotstate doctor` and its `--fix` actions (area 6).
//!
//! These drive the real `Doctor::run_diagnostics` pipeline against the
//! isolated `TestEnv`, with environment overrides for home, config and
//! backup directories.
//!
//! Run serially (env overrides): `cargo test --test doctor_fixes -- --test-threads=1`

mod common;

use anyhow::Result;
use common::TestEnv;
use dotstate::config::{Config, RepoMode};
use dotstate::utils::doctor::{
    Doctor, DoctorOptions, DoctorReport, ValidationResult, ValidationStatus,
};

fn doctor_config(env: &TestEnv, active_profile: &str, backup_enabled: bool) -> Config {
    Config {
        repo_path: env.repo_path.clone(),
        repo_mode: RepoMode::Local,
        active_profile: active_profile.to_string(),
        profile_activated: true,
        backup_enabled,
        ..Config::default()
    }
}

fn run_doctor(config: Config, fix: bool) -> Result<DoctorReport> {
    let options = DoctorOptions {
        fix_mode: fix,
        verbose: false,
        json_output: true,
    };
    let mut doctor = Doctor::new(config, options);
    doctor.run_diagnostics()
}

fn result_for<'a>(report: &'a DoctorReport, check_name: &str) -> Option<&'a ValidationResult> {
    report.results.iter().find(|r| r.check_name == check_name)
}

/// Finding 19: the dangling-symlink result must carry the check's real
/// duration, not ~0 from a fresh `Instant::now()` created at `add_result`
/// time. With enough entries the scan measurably exceeds 1ms, while the
/// buggy version always reports 0.
#[test]
fn doctor_dangling_result_reports_real_duration() -> Result<()> {
    let env = TestEnv::new()
        .with_profile("work")
        .with_activated_profile("work")
        .with_env_override()
        .build()?;

    // 2000 tracked symlinks whose storage files are gone: all dangling.
    let home = env.home_dir.clone();
    let mut tracking = env.load_tracking()?;
    for i in 0..2000 {
        let name = format!(".dangling_{i}");
        let target = home.join(&name);
        let source = env.repo_file_path(&format!("work/.missing_{i}"));
        std::os::unix::fs::symlink(&source, &target)?;
        tracking
            .symlinks
            .push(dotstate::utils::symlink_manager::TrackedSymlink {
                target,
                source,
                created_at: chrono::Utc::now(),
                backup: None,
            });
    }
    env.save_tracking(&tracking)?;

    let config = doctor_config(&env, "work", false);
    let report = run_doctor(config, false)?;

    let dangling = result_for(&report, "dangling").expect("dangling check missing");
    assert_eq!(dangling.status, ValidationStatus::Error);
    assert!(
        dangling.duration_ms >= 1,
        "duration must reflect the scan, got {} ms",
        dangling.duration_ms
    );

    Ok(())
}

/// Finding 17: a missing manifest must be reported with a backfill fix,
/// not passed as "0 profiles" while every other consumer backfills from
/// the repo folders.
#[test]
fn doctor_fix_rebuilds_missing_manifest_from_repo_folders() -> Result<()> {
    let env = TestEnv::new()
        .with_profile("work")
        .with_activated_profile("work")
        .with_synced_file("work", ".zshrc", "stored content")
        .with_env_override()
        .build()?;

    // Remove the manifest: the repo folders still hold the profile.
    let manifest_path = env.repo_path.join(".dotstate-profiles.toml");
    std::fs::remove_file(&manifest_path)?;

    let config = doctor_config(&env, "work", false);
    let report = run_doctor(config, true)?;

    // The fix ran: a manifest exists again and knows the profile.
    assert!(manifest_path.exists(), "the fix must recreate the manifest");
    let manifest = env.load_manifest()?;
    assert!(manifest.profiles.iter().any(|p| p.name == "work"));

    // The missing-manifest report was repaired, not passed as "0 profiles".
    let res = result_for(&report, "manifest").expect("manifest check missing");
    assert_eq!(res.status, ValidationStatus::Pass);
    assert!(res.message.starts_with("Fixed:"), "got: {}", res.message);

    Ok(())
}

/// Finding 14: a missing symlink must be reported once, with one remedy.
/// The orphan check ("Clean up missing symlinks") and the validity check
/// ("Re-activate profile") fired on the same condition with opposite
/// advice. Re-activation is the owner: it rebuilds the state the manifest
/// expects, while cleaning tracking alone leaves the coverage check
/// advising re-activation anyway.
#[test]
fn doctor_reports_missing_symlink_once_with_one_remedy() -> Result<()> {
    let env = TestEnv::new()
        .with_profile("work")
        .with_activated_profile("work")
        .with_synced_file("work", ".zshrc", "stored content")
        .with_env_override()
        .build()?;

    // Lose the symlink: the tracking entry stays, nothing sits at the path.
    std::fs::remove_file(env.home_path(".zshrc"))?;

    let config = doctor_config(&env, "work", false);
    let report = run_doctor(config, true)?;

    // The orphan duplicate is gone ...
    assert!(
        result_for(&report, "orphaned").is_none(),
        "the missing-symlink condition must have a single owner"
    );

    // ... and the validity check owns it, repaired by re-activation.
    let broken = result_for(&report, "broken").expect("the missing symlink must still be reported");
    assert_eq!(broken.status, ValidationStatus::Pass);
    assert!(
        broken.message.starts_with("Fixed:"),
        "got: {}",
        broken.message
    );

    // The link is back and still tracked.
    env.assert_symlink_points_to(".zshrc", &env.profile_file_path("work", ".zshrc"));
    env.assert_file_tracked(".zshrc");

    Ok(())
}

/// Finding 11: a repo whose only remote is named something other than
/// "origin" must still produce a `git_remote` result, not vanish.
#[test]
fn doctor_reports_missing_origin_remote() -> Result<()> {
    let env = TestEnv::new()
        .with_profile("work")
        .with_activated_profile("work")
        .with_git()
        .with_env_override()
        .build()?;

    std::process::Command::new("git")
        .args(["remote", "add", "upstream", "https://example.com/repo.git"])
        .current_dir(&env.repo_path)
        .output()?;

    let config = doctor_config(&env, "work", false);
    let report = run_doctor(config, false)?;

    let remote = result_for(&report, "git_remote")
        .expect("a git_remote result must exist even when only non-origin remotes are configured");
    assert_eq!(remote.status, ValidationStatus::Warning);
    assert!(remote.message.contains("origin"), "got: {}", remote.message);

    Ok(())
}

/// Finding 11: a failing `git status` must not pass as "Working tree
/// clean"; empty stdout from a broken repo is not a clean tree.
#[test]
fn doctor_does_not_report_clean_tree_when_git_fails() -> Result<()> {
    let env = TestEnv::new()
        .with_profile("work")
        .with_activated_profile("work")
        .with_env_override()
        .build()?;

    // A junk .git directory: is_git_repo() says yes, git commands fail.
    std::fs::create_dir_all(env.repo_path.join(".git"))?;
    std::fs::write(
        env.repo_path.join(".git").join("junk"),
        "not a real git dir",
    )?;

    let config = doctor_config(&env, "work", false);
    let report = run_doctor(config, false)?;

    let status = result_for(&report, "git_status")
        .expect("a git_status result must exist even when git fails");
    assert_ne!(
        status.status,
        ValidationStatus::Pass,
        "a failing git status must not pass as a clean tree, got: {}",
        status.message
    );

    let remote = result_for(&report, "git_remote")
        .expect("a git_remote result must exist even when git fails");
    assert_ne!(remote.status, ValidationStatus::Pass);

    Ok(())
}

/// Finding 10: a real file sitting where a tracked symlink belongs must be
/// reported as such, not folded into "points to wrong targets" (the
/// accurate text was only shown with --verbose).
#[test]
fn doctor_reports_real_file_at_tracked_path_as_not_a_symlink() -> Result<()> {
    let env = TestEnv::new()
        .with_profile("work")
        .with_activated_profile("work")
        .with_synced_file("work", ".zshrc", "stored content")
        .with_env_override()
        .build()?;

    // Replace the symlink with a real file.
    std::fs::remove_file(env.home_path(".zshrc"))?;
    env.create_home_file(".zshrc", "real file content")?;

    let config = doctor_config(&env, "work", false);
    let report = run_doctor(config, false)?;

    let not_symlink = result_for(&report, "not-symlink")
        .expect("a check must name the real file at the tracked path");
    assert_eq!(not_symlink.status, ValidationStatus::Error);
    assert!(
        not_symlink.message.contains(".zshrc"),
        "the message must name the path, got: {}",
        not_symlink.message
    );
    assert!(
        not_symlink.message.contains("instead of a symlink"),
        "got: {}",
        not_symlink.message
    );

    // The wrong-target bucket must not claim this case.
    if let Some(r) = result_for(&report, "invalid") {
        assert!(
            !r.message.contains("point to wrong targets"),
            "a real file is not a wrong target"
        );
    }

    Ok(())
}

/// Finding 9: coverage and validity must compare tracked sources against
/// the winning layer (`ResolvedFile.source_profile`). A link recorded from
/// common while the active profile's own copy wins must not pass both
/// checks.
#[test]
fn doctor_rejects_tracking_entry_from_the_non_winning_layer() -> Result<()> {
    let env = TestEnv::new()
        .with_profile("work")
        .with_activated_profile("work")
        .with_common_file(".tmux.conf", "common content")
        .with_env_override()
        .build()?;

    // The link and tracking point at the common copy (built above). Now
    // give work its own copy: it wins over common.
    let work_copy = env.profile_file_path("work", ".tmux.conf");
    std::fs::create_dir_all(work_copy.parent().unwrap())?;
    std::fs::write(&work_copy, "work content")?;
    let mut manifest = env.load_manifest()?;
    manifest
        .profiles
        .iter_mut()
        .find(|p| p.name == "work")
        .unwrap()
        .synced_files
        .push(".tmux.conf".to_string());
    manifest.save(&env.repo_path)?;

    let config = doctor_config(&env, "work", false);
    // Verbose so the invalid result carries its per-link details.
    let options = DoctorOptions {
        fix_mode: false,
        verbose: true,
        json_output: true,
    };
    let mut doctor = Doctor::new(config, options);
    let report = doctor.run_diagnostics()?;
    let coverage = result_for(&report, "coverage").expect("coverage check missing");
    assert_eq!(
        coverage.status,
        ValidationStatus::Error,
        "a tracking entry from the non-winning layer must not count as coverage"
    );
    assert!(coverage.message.contains("not tracked"));

    // Validity: the link points at the common copy while the work copy wins.
    let validity = result_for(&report, "invalid").expect("invalid check missing");
    assert_eq!(validity.status, ValidationStatus::Error);
    let detail = validity
        .details
        .as_ref()
        .and_then(|d| d.first())
        .cloned()
        .unwrap_or_default();
    assert!(
        detail.contains("work"),
        "the message must name the winning layer's path, got: {detail}"
    );

    Ok(())
}

/// Finding 6: the Profiles existence check must cover the whole
/// inheritance chain, not just the active profile's own list. A file
/// stored in an ancestor profile and missing on disk must be reported.
#[test]
fn doctor_profile_files_check_covers_ancestor_layers() -> Result<()> {
    let env = TestEnv::new()
        .with_profile("base")
        .with_profile("work")
        .with_activated_profile("work")
        .with_env_override()
        .build()?;

    // work inherits from base; base stores a file work does not list.
    let base_file = env.repo_file_path("base/.base-file");
    std::fs::create_dir_all(base_file.parent().unwrap())?;
    std::fs::write(&base_file, "base content")?;

    let mut manifest = env.load_manifest()?;
    manifest
        .profiles
        .iter_mut()
        .find(|p| p.name == "base")
        .unwrap()
        .synced_files
        .push(".base-file".to_string());
    manifest
        .profiles
        .iter_mut()
        .find(|p| p.name == "work")
        .unwrap()
        .inherits = Some("base".to_string());
    manifest.save(&env.repo_path)?;

    let config = doctor_config(&env, "work", false);

    // With the ancestor file present, the check passes.
    let report = run_doctor(config.clone(), false)?;
    let res = result_for(&report, "profile_files").expect("profile_files check missing");
    assert_eq!(res.status, ValidationStatus::Pass);

    // Remove the ancestor's stored copy: the check must report it missing.
    std::fs::remove_file(&base_file)?;
    let report = run_doctor(config, false)?;
    let res = result_for(&report, "profile_files").expect("profile_files check missing");
    assert_eq!(
        res.status,
        ValidationStatus::Error,
        "a file stored in an ancestor profile must be covered by the Profiles check"
    );
    assert!(res.message.contains("missing"));

    Ok(())
}

/// Finding 5: the "Rebuild manifest" fix is offered exactly when loading
/// the manifest failed, but `load_or_backfill` re-runs the same failing
/// `load` and rebuilds nothing. The fix must move the corrupt file aside
/// (kept, never deleted) and rebuild from the repo folders.
#[test]
fn doctor_fix_rebuild_manifest_replaces_corrupt_file_and_keeps_copy() -> Result<()> {
    let env = TestEnv::new()
        .with_profile("work")
        .with_activated_profile("work")
        .with_synced_file("work", ".zshrc", "stored content")
        .with_env_override()
        .build()?;

    // Corrupt the manifest: garbage that cannot be parsed.
    let manifest_path = env.repo_path.join(".dotstate-profiles.toml");
    let garbage = "this is = = not valid toml {{{";
    std::fs::write(&manifest_path, garbage)?;

    let config = doctor_config(&env, "work", false);
    let report = run_doctor(config, true)?;

    // A fresh, parseable manifest exists and knows the profile from the
    // repo folders.
    let manifest = env.load_manifest()?;
    assert!(
        manifest.profiles.iter().any(|p| p.name == "work"),
        "rebuilt manifest must contain the 'work' profile scanned from the repo"
    );

    // The corrupt file was moved aside, not deleted.
    let aside = manifest_path.with_extension("toml.corrupt");
    assert_eq!(
        std::fs::read_to_string(&aside)?,
        garbage,
        "the corrupt manifest must be moved aside, not deleted"
    );

    // The manifest check was repaired: no errors remain.
    assert_eq!(report.summary.errors, 0);
    assert!(report.summary.fixed >= 1);

    Ok(())
}

/// Finding 5 (review round 2): the aside copy must never overwrite an
/// earlier saved copy. The fixed `.toml.corrupt` name would silently
/// replace the file a previous failed run moved aside; the new corrupt
/// manifest has to get a name that does not exist yet.
#[test]
fn doctor_fix_rebuild_manifest_keeps_an_earlier_corrupt_copy() -> Result<()> {
    let env = TestEnv::new()
        .with_profile("work")
        .with_activated_profile("work")
        .with_synced_file("work", ".zshrc", "stored content")
        .with_env_override()
        .build()?;

    // Corrupt the manifest: garbage that cannot be parsed.
    let manifest_path = env.repo_path.join(".dotstate-profiles.toml");
    let garbage = "this is = = not valid toml {{{";
    std::fs::write(&manifest_path, garbage)?;

    // Simulate an earlier failed run: the fixed aside name already holds
    // an older corrupt copy with known content.
    let aside = manifest_path.with_extension("toml.corrupt");
    std::fs::write(&aside, "earlier corrupt copy")?;

    let config = doctor_config(&env, "work", false);
    let _report = run_doctor(config, true)?;

    // The earlier copy is untouched.
    assert_eq!(
        std::fs::read_to_string(&aside)?,
        "earlier corrupt copy",
        "the fix must never overwrite an earlier aside copy"
    );

    // The new corrupt manifest got its own numbered aside copy.
    let numbered = env.repo_path.join(".dotstate-profiles.toml.corrupt-1");
    assert_eq!(
        std::fs::read_to_string(&numbered)?,
        garbage,
        "the second corrupt copy must be saved under a fresh name"
    );

    // The manifest was rebuilt.
    let manifest = env.load_manifest()?;
    assert!(manifest.profiles.iter().any(|p| p.name == "work"));

    Ok(())
}

/// Finding 4: a successful fix must clear the issue it repaired, so the
/// summary, verdict and exit code stop reporting it. Here a real file sits
/// where a tracked symlink belongs (an Error); the fix recreates the link.
#[test]
fn doctor_fix_successful_fix_clears_the_error_from_the_summary() -> Result<()> {
    let env = TestEnv::new()
        .with_profile("work")
        .with_activated_profile("work")
        .with_synced_file("work", ".zshrc", "stored content")
        .with_env_override()
        .build()?;

    // Replace the symlink with a real file: validity reports an Error.
    std::fs::remove_file(env.home_path(".zshrc"))?;
    env.create_home_file(".zshrc", "real file content")?;

    let config = doctor_config(&env, "work", true);
    let report = run_doctor(config, true)?;

    // The fix ran and the repaired issue no longer counts as an error.
    assert_eq!(report.summary.errors, 0);
    assert_eq!(report.summary.fixed, 1);
    env.assert_symlink_points_to(".zshrc", &env.profile_file_path("work", ".zshrc"));

    Ok(())
}

/// Finding 4: a fix that cannot run must not count as fixed, and the issue
/// must stay reported. With no active profile, "Re-activate profile" fails.
#[test]
fn doctor_fix_failed_fix_is_not_counted_as_fixed() -> Result<()> {
    let env = TestEnv::new()
        .with_profile("work")
        .with_activated_profile("work")
        .with_synced_file("work", ".zshrc", "stored content")
        .with_env_override()
        .build()?;

    // Nothing tracked and no profile named in the config: the fix cannot run.
    let mut tracking = env.load_tracking()?;
    tracking.symlinks.clear();
    tracking.active_profile = String::new();
    env.save_tracking(&tracking)?;

    let config = doctor_config(&env, "", false);
    let report = run_doctor(config, true)?;

    assert_eq!(report.summary.fixed, 0);
    let tracking_result = result_for(&report, "tracking").expect("tracking check missing");
    assert_eq!(tracking_result.status, ValidationStatus::Warning);

    Ok(())
}

/// Finding 3: the "Sync activation state" fix must reconcile the tracking
/// file with the config, not just clear the config flag. Clearing the flag
/// leaves a stale tracking file with live symlinks that scores healthy on
/// the next run.
#[test]
fn doctor_fix_sync_activation_state_repoints_tracking_to_config() -> Result<()> {
    let env = TestEnv::new()
        .with_profile("work")
        .with_activated_profile("work")
        .with_synced_file("work", ".zshrc", "stored content")
        .with_env_override()
        .build()?;

    // Stale tracking file: symlinks are live, but tracking lost the profile.
    let mut tracking = env.load_tracking()?;
    tracking.active_profile = String::new();
    env.save_tracking(&tracking)?;

    let config = doctor_config(&env, "work", false);
    let _report = run_doctor(config, true)?;

    // Tracking is reconciled with the config ...
    let tracking = env.load_tracking()?;
    assert_eq!(tracking.active_profile, "work");

    // ... the config keeps saying the profile is active (it was the truthful
    // side), and the symlinks are untouched.
    let saved = Config::load_or_create(&env.config_path())?;
    assert!(saved.profile_activated);
    assert_eq!(saved.active_profile, "work");
    env.assert_symlink_points_to(".zshrc", &env.profile_file_path("work", ".zshrc"));

    Ok(())
}

/// Finding 2: `doctor --fix` "Re-activate profile" must honour the
/// configured backup setting. With backups enabled, the real home file that
/// gets replaced by a symlink has to be backed up first.
#[test]
fn doctor_fix_reactivate_backs_up_home_file_when_config_says_so() -> Result<()> {
    let env = TestEnv::new()
        .with_profile("work")
        .with_activated_profile("work")
        .with_synced_file("work", ".zshrc", "stored content")
        .with_env_override()
        .build()?;

    // Simulate the state the fix is offered for: the manifest tracks .zshrc
    // but nothing is linked, and a real (untracked) home file sits there.
    std::fs::remove_file(env.home_path(".zshrc"))?;
    env.create_home_file(".zshrc", "original home content")?;
    let mut tracking = env.load_tracking()?;
    tracking.symlinks.clear();
    env.save_tracking(&tracking)?;

    let config = doctor_config(&env, "work", true);
    let _report = run_doctor(config, true)?;

    // The link was recreated ...
    env.assert_symlink_points_to(".zshrc", &env.profile_file_path("work", ".zshrc"));

    // ... and the real home file was backed up before it was replaced.
    let mut backup_files = Vec::new();
    for session in std::fs::read_dir(&env.backup_dir)?.flatten() {
        if session.path().is_dir() {
            for f in std::fs::read_dir(session.path())?.flatten() {
                backup_files.push(f.path());
            }
        }
    }
    let backed_up = backup_files
        .iter()
        .find(|p| p.file_name().is_some_and(|n| n == ".zshrc"))
        .expect("no backup of .zshrc was created even though backups are enabled");
    assert_eq!(
        std::fs::read_to_string(backed_up)?,
        "original home content",
        "backup must hold the original home file content"
    );

    Ok(())
}
