//! CLI integration tests for `dotstate profile switch` operation counts.
//!
//! Spawns the real binary with every directory pointed at the test's temp dir
//! (same isolation as `cli_files_layers.rs`).
//!
//! Skipped operations (a link already in the right state, so nothing was
//! removed or created) must not be counted as created/removed symlinks.

mod common;

use anyhow::Result;
use common::TestEnv;
use std::process::{Command, Stdio};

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

/// Setup for a switch to `work` where the target link is already in place:
///
/// * `default` tracks `.tst1/a.txt` (its link exists and is tracked when
///   `activated`, so deactivation has one real removal to do).
/// * `work` tracks `.tst2/b.txt`, and the home link for it is pre-created
///   correctly and left untracked — deactivation never touches it, so the
///   activation finds it already correct: Skipped, nothing created.
fn env_with_prelinked_target(activated: bool) -> Result<TestEnv> {
    let file_a = ".tst1/a.txt";
    let file_b = ".tst2/b.txt";

    let env = TestEnv::new()
        .with_profile("default")
        .with_profile("work")
        .with_synced_file("default", file_a, "hi")
        .with_git();
    let env = if activated {
        env.with_activated_profile("default")
    } else {
        env.with_selected_profile("default")
    }
    .build()?;

    // Track file B in the work profile.
    let mut manifest = env.load_manifest()?;
    let work = manifest
        .profiles
        .iter_mut()
        .find(|p| p.name == "work")
        .expect("work profile");
    work.synced_files.push(file_b.to_string());
    manifest.save(&env.repo_path)?;

    // The work copy in the repo, and a correct untracked home link for it.
    let work_file = env.profile_file_path("work", file_b);
    std::fs::create_dir_all(work_file.parent().unwrap())?;
    std::fs::write(&work_file, "work")?;
    std::fs::create_dir_all(env.home_path(file_b).parent().unwrap())?;
    std::os::unix::fs::symlink(&work_file, env.home_path(file_b))?;

    Ok(env)
}

/// Active-profile switch goes through `ProfileService`: the pre-created link
/// is Skipped, so it must not be counted as created.
#[test]
fn switch_does_not_count_untouched_links_as_created() -> Result<()> {
    let env = env_with_prelinked_target(true)?;
    let file_b = ".tst2/b.txt";

    let (ok, out) = run(&env, &["profile", "switch", "work"]);
    assert!(ok, "{out}");
    assert!(
        out.contains("created 0 symlinks"),
        "the pre-existing link was not created: {out}"
    );
    assert!(
        out.contains("already in the right state"),
        "the skipped link must be reported separately: {out}"
    );
    env.assert_symlink_points_to(file_b, &env.profile_file_path("work", file_b));
    Ok(())
}

/// Deactivated switch activates directly: same rule for the created total.
#[test]
fn deactivated_switch_does_not_count_untouched_links_as_created() -> Result<()> {
    let env = env_with_prelinked_target(false)?;
    let file_b = ".tst2/b.txt";

    let (ok, out) = run(&env, &["profile", "switch", "work"]);
    assert!(ok, "{out}");
    assert!(
        out.contains("Activated 0 symlinks"),
        "the pre-existing link was not created: {out}"
    );
    assert!(
        out.contains("1 symlinks were already in place"),
        "the skipped link must be reported separately: {out}"
    );
    env.assert_symlink_points_to(file_b, &env.profile_file_path("work", file_b));
    Ok(())
}
