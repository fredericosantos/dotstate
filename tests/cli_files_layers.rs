//! CLI integration tests for `add/remove --profile` and `move`.
//!
//! Spawns the real binary with every directory pointed at the test's temp dir
//! (same isolation as `cli_packages_common.rs`).

mod common;

use anyhow::Result;
use common::TestEnv;
use std::process::{Command, Stdio};

fn env() -> Result<TestEnv> {
    let env = TestEnv::new()
        .with_profile("macos")
        .with_profile("macbook-pro")
        .with_profile("macbook-air")
        .with_activated_profile("macbook-pro")
        .with_home_file(".zshenv.d/50-rex.zsh", "rex")
        .with_git()
        .build()?;
    let mut manifest = env.load_manifest()?;
    for child in ["macbook-pro", "macbook-air"] {
        manifest.set_inherits(child, Some("macos".to_string()))?;
    }
    manifest.save(&env.repo_path)?;
    Ok(env)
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

#[test]
fn move_to_parent_with_no_profile_switch() -> Result<()> {
    let env = env()?;
    let file = ".zshenv.d/50-rex.zsh";

    let (ok, out) = run(&env, &["add", file, "--profile", "macbook-pro", "--yes"]);
    assert!(ok, "{out}");
    env.assert_symlink_points_to(file, &env.profile_file_path("macbook-pro", file));

    let (ok, out) = run(&env, &["move", file, "--to", "macos", "--yes"]);
    assert!(ok, "{out}");
    env.assert_symlink_points_to(file, &env.profile_file_path("macos", file));
    let manifest = env.load_manifest()?;
    assert_eq!(manifest.layer_files("macos")?, &[file.to_string()]);
    assert_eq!(manifest.layer_files("macbook-pro")?.len(), 0);
    env.assert_active_profile("macbook-pro");
    Ok(())
}

#[test]
fn remove_from_non_active_profile() -> Result<()> {
    let env = env()?;
    let file = ".zshenv.d/50-rex.zsh";
    let (ok, out) = run(&env, &["add", file, "--profile", "macbook-air", "--yes"]);
    assert!(ok, "{out}");
    env.assert_home_regular_file(file);

    let (ok, out) = run(&env, &["remove", file, "--profile", "macbook-air", "--yes"]);
    assert!(ok, "{out}");
    assert_eq!(env.load_manifest()?.layer_files("macbook-air")?.len(), 0);
    env.assert_home_regular_file(file);
    Ok(())
}

#[test]
fn remove_keeps_the_custom_files_entry_like_the_tui() -> Result<()> {
    let env = env()?;
    let file = ".custom-test-rc";
    env.create_home_file(file, "mine")?;

    // Adding to the active profile records it as a custom file.
    let (ok, out) = run(&env, &["add", file, "--yes"]);
    assert!(ok, "{out}");
    assert!(env.load_config()?.custom_files.contains(&file.to_string()));

    let (ok, out) = run(&env, &["remove", file, "--yes"]);
    assert!(ok, "{out}");
    assert_eq!(env.load_manifest()?.layer_files("macbook-pro")?.len(), 0);

    // Unsyncing must not drop the listing entry: the TUI leaves
    // custom_files alone, and removing a file from the list is a separate
    // guarded action there.
    let config = env.load_config()?;
    assert!(
        config.custom_files.contains(&file.to_string()),
        "remove deleted the custom_files entry: {:?}",
        config.custom_files
    );
    Ok(())
}

#[test]
fn remove_common_says_which_layers_still_track_the_file() -> Result<()> {
    let env = env()?;
    let file = ".shared-rc";
    env.create_home_file(file, "shared")?;

    // Tracked in common and in a sibling profile outside the active chain.
    let (ok, out) = run(&env, &["add", file, "--profile", "macbook-air", "--yes"]);
    assert!(ok, "{out}");
    let (ok, out) = run(&env, &["add", file, "--common", "--yes"]);
    assert!(ok, "{out}");

    let (ok, out) = run(&env, &["remove", file, "--common", "--yes"]);
    assert!(ok, "{out}");

    // The active chain lost the file, but macbook-air still tracks it:
    // "no longer managed" would be a lie.
    assert!(out.contains("still tracked in macbook-air"), "{out}");
    assert!(!out.contains("no longer managed"), "{out}");
    let manifest = env.load_manifest()?;
    assert_eq!(manifest.layer_files("macbook-air")?, &[file.to_string()]);
    Ok(())
}

#[test]
fn profile_and_common_conflict() -> Result<()> {
    let env = env()?;
    for cmd in ["add", "remove"] {
        let (ok, out) = run(
            &env,
            &[cmd, ".x", "--profile", "macos", "--common", "--yes"],
        );
        assert!(!ok);
        assert!(out.contains("cannot be used with"), "{out}");
    }
    Ok(())
}

#[test]
fn unknown_profile_is_rejected() -> Result<()> {
    let env = env()?;
    let (ok, out) = run(&env, &["remove", ".x", "--profile", "nope", "--yes"]);
    assert!(!ok);
    assert!(out.contains("Profile 'nope' not found"), "{out}");
    let (ok, out) = run(&env, &["move", ".x", "--to", "nope", "--yes"]);
    assert!(!ok);
    assert!(out.contains("Profile 'nope' not found"), "{out}");
    Ok(())
}

#[test]
fn remove_never_reports_success_for_a_restore_that_cannot_happen() -> Result<()> {
    let env = env()?;
    let file = ".tst1/a.txt";
    std::fs::create_dir_all(env.home_path(".tst1"))?;
    std::fs::write(env.home_path(file), "hi")?;
    let (ok, out) = run(&env, &["add", file, "--common", "--yes"]);
    assert!(ok, "{out}");
    std::fs::remove_dir_all(env.home_path(".tst1"))?;
    std::os::unix::fs::symlink(env.common_path().join(".tst1"), env.home_path(".tst1"))?;

    let (ok, out) = run(&env, &["remove", file, "--common", "--yes"]);
    assert!(!ok, "{out}");
    assert!(!out.contains("✅"), "{out}");
    assert_eq!(std::fs::read_to_string(env.common_path().join(file))?, "hi");
    Ok(())
}
